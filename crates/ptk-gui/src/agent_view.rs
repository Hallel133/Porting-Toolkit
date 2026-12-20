//! The Advanced tab: a conversation with the porting agent.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Frame, Key, KeyboardShortcut, Layout, Margin,
    Modifiers, RichText, ScrollArea, Stroke, TextEdit, Ui, vec2,
};
use ptk_agent::{Agent, COMMANDS_SANDBOXED, Client, End, Event, Mode, Risk, Source, Workspace};

use crate::app::{App, ToastKind};
use crate::bidi;
use crate::theme::*;
use crate::widgets::{self, badge, card, hint, primary};

const KEYS_URL: &str = "https://platform.claude.com/settings/keys";
const COLUMN: f32 = 860.0;

type Connected = Result<Option<(Client, Source)>, String>;

#[derive(Default)]
enum Connection {
    #[default]
    Unchecked,
    Checking(Receiver<Connected>),
    Missing,
    Ready(Client, Source),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolState {
    Running,
    Asking(Risk),
    Ok,
    Failed,
}

struct ToolItem {
    id: String,
    action: String,
    subject: String,
    detail: String,
    reason: String,
    output: String,
    state: ToolState,
    open: bool,
}

enum Item {
    User(String),
    Text(String),
    Note(String),
    Tool(ToolItem),
    Problem(String),
}

struct Conversation {
    agent: Agent,
    events: Receiver<Event>,
    project: PathBuf,
}

/// State of the Advanced tab.
#[derive(Default)]
pub struct AgentPanel {
    connection: Connection,
    show_connection: bool,
    key: String,
    chat: Option<Conversation>,
    items: Vec<Item>,
    input: String,
    mode: Mode,
    running: bool,
    /// The next text or note continues the last item.
    streaming: bool,
    tokens: (i64, i64, i64),
    /// Sent once the connection is ready (`--ask`).
    ask_on_start: Option<String>,
}

impl AgentPanel {
    pub fn new(ask_on_start: Option<String>) -> Self {
        AgentPanel {
            ask_on_start,
            ..Default::default()
        }
    }

    /// Working on its own right now (not waiting for the user).
    pub fn busy(&self) -> bool {
        self.ask_on_start.is_some()
            || matches!(self.connection, Connection::Checking(_))
            || (self.running && !self.asking())
    }

    fn asking(&self) -> bool {
        self.items
            .iter()
            .any(|i| matches!(i, Item::Tool(t) if matches!(t.state, ToolState::Asking(_))))
    }

    fn reset(&mut self) {
        self.chat = None;
        self.items.clear();
        self.running = false;
        self.streaming = false;
        self.tokens = (0, 0, 0);
    }

    fn tool(&mut self, id: &str) -> Option<&mut ToolItem> {
        self.items.iter_mut().rev().find_map(|i| match i {
            Item::Tool(t) if t.id == id => Some(t),
            _ => None,
        })
    }

    /// Returns the project file that changed, if any.
    fn apply(&mut self, e: Event) -> Option<String> {
        match e {
            Event::Text(t) => match self.items.last_mut() {
                Some(Item::Text(s)) if self.streaming => s.push_str(&t),
                _ => {
                    self.items.push(Item::Text(t));
                    self.streaming = true;
                }
            },
            Event::Note(t) => match self.items.last_mut() {
                Some(Item::Note(s)) if self.streaming => s.push_str(&t),
                _ => {
                    self.items.push(Item::Note(t));
                    self.streaming = true;
                }
            },
            Event::BlockEnd => self.streaming = false,
            Event::ToolStart {
                id,
                action,
                subject,
                detail,
            } => self.items.push(Item::Tool(ToolItem {
                id,
                action,
                subject,
                detail,
                reason: String::new(),
                output: String::new(),
                state: ToolState::Running,
                open: false,
            })),
            Event::Approval { id, risk, reason } => {
                if let Some(t) = self.tool(&id) {
                    t.state = ToolState::Asking(risk);
                    t.reason = reason;
                }
            }
            Event::ToolProgress { id, text } => {
                if let Some(t) = self.tool(&id) {
                    t.output = text;
                }
            }
            Event::ToolEnd { id, ok, output } => {
                if let Some(t) = self.tool(&id) {
                    t.state = if ok { ToolState::Ok } else { ToolState::Failed };
                    t.output = output;
                }
            }
            Event::Changed(path) => return Some(path),
            Event::Usage {
                input,
                cached,
                output,
            } => {
                self.tokens.0 += input;
                self.tokens.1 += cached;
                self.tokens.2 += output;
            }
            Event::Done(end) => {
                self.running = false;
                self.streaming = false;
                match end {
                    End::Finished => {}
                    End::Stopped => self.items.push(Item::Problem("Stopped.".into())),
                    End::Failed(e) => self.items.push(Item::Problem(e)),
                }
            }
        }
        None
    }
}

impl App {
    /// Takes in what the agent did since the last frame, on every tab.
    pub fn poll_agent(&mut self, ctx: &egui::Context) {
        let found = match &self.agent.connection {
            Connection::Checking(rx) => rx.try_recv().ok(),
            _ => None,
        };
        if let Some(r) = found {
            self.agent.connection = match r {
                Ok(Some((client, source))) => Connection::Ready(client, source),
                Ok(None) => Connection::Missing,
                Err(e) => Connection::Failed(e),
            };
        }
        let events: Vec<Event> = match &self.agent.chat {
            Some(c) => c.events.try_iter().collect(),
            None => Vec::new(),
        };
        for e in events {
            let asks = matches!(e, Event::Approval { .. });
            if let Some(path) = self.agent.apply(e) {
                let ours = self.agent.chat.as_ref().map(|c| c.project.clone());
                if path == "ptk.json" && self.project.as_ref().map(|p| &p.dir) == ours.as_ref() {
                    self.reload_project();
                }
            }
            if asks && self.view != crate::app::View::Advanced {
                self.notify(
                    "The agent is waiting for your approval".into(),
                    ToastKind::Info,
                );
            }
        }
        if self.agent.ask_on_start.is_some() {
            match self.agent.connection {
                Connection::Unchecked => self.check_connection(ctx),
                Connection::Ready(..) => {
                    self.agent.input = self.agent.ask_on_start.take().unwrap_or_default();
                    self.send_to_agent(ctx);
                }
                Connection::Missing | Connection::Failed(_) => self.agent.ask_on_start = None,
                Connection::Checking(_) => {}
            }
        }
    }

    fn check_connection(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(ptk_agent::connect());
            ctx.request_repaint();
        });
        self.agent.connection = Connection::Checking(rx);
    }

    fn send_to_agent(&mut self, ctx: &egui::Context) {
        let text = self.agent.input.trim().to_owned();
        let Some(project) = self.project.as_ref().map(|p| p.dir.clone()) else {
            return;
        };
        if text.is_empty() || self.agent.running || !self.flush_project() {
            return;
        }
        if self.agent.chat.is_none() {
            let Connection::Ready(client, _) = &self.agent.connection else {
                return;
            };
            let game = ptk_core::convert::game_for(&project, None).ok();
            let workspace = match Workspace::new(&project, game.as_deref()) {
                Ok(w) => w,
                Err(e) => return self.notify(e, ToastKind::Error),
            };
            let (tx, events) = channel();
            let repaint = ctx.clone();
            let agent = Agent::start(
                client.clone(),
                workspace,
                self.agent_model(),
                self.agent_effort(),
                move |e| {
                    let _ = tx.send(e);
                    repaint.request_repaint();
                },
            );
            self.agent.chat = Some(Conversation {
                agent,
                events,
                project,
            });
        }
        if let Some(c) = &self.agent.chat {
            c.agent.set_mode(self.agent.mode);
            c.agent.send(text.clone());
            self.agent.items.push(Item::User(text));
            self.agent.input.clear();
            self.agent.running = true;
        }
    }

    fn agent_model(&self) -> &str {
        let saved = self.app_settings.agent_model.as_deref();
        ptk_agent::MODELS
            .iter()
            .map(|m| m.0)
            .find(|m| saved == Some(m))
            .unwrap_or(ptk_agent::MODELS[0].0)
    }

    fn agent_effort(&self) -> &str {
        let saved = self.app_settings.agent_effort.as_deref();
        ptk_agent::EFFORTS
            .into_iter()
            .find(|e| saved == Some(e))
            .unwrap_or(ptk_agent::DEFAULT_EFFORT)
    }

    /// The whole page: header, conversation, message box.
    pub fn agent_page(&mut self, ui: &mut Ui) {
        if matches!(self.agent.connection, Connection::Unchecked) {
            self.check_connection(ui.ctx());
        }
        let side = ((ui.available_width() - COLUMN) / 2.0).max(20.0);
        let margin = Margin {
            left: side.min(120.0) as i8,
            right: side.min(120.0) as i8,
            top: 14,
            bottom: 14,
        };
        Frame::new().inner_margin(margin).show(ui, |ui| {
            self.agent_header(ui);
            ui.add_space(8.0);
            let ready = matches!(self.agent.connection, Connection::Ready(..));
            if !ready || self.agent.show_connection {
                ScrollArea::vertical().show(ui, |ui| self.connection_card(ui));
                return;
            }
            let Some(project) = self.project.as_ref().map(|p| p.dir.clone()) else {
                card(ui, |ui| {
                    widgets::card_title(ui, "Open a project first");
                    hint(ui, "The agent works in one project and its game. Open or import one under Projects, then come back here.");
                });
                return;
            };
            let other = self.agent.chat.as_ref().is_some_and(|c| c.project != project);
            egui::TopBottomPanel::bottom("agent-composer")
                .frame(Frame::new().inner_margin(Margin {
                    top: 8,
                    ..Margin::ZERO
                }))
                .show_separator_line(false)
                .show_inside(ui, |ui| {
                    if other {
                        self.other_project(ui);
                    } else {
                        self.composer(ui);
                    }
                });
            egui::CentralPanel::default()
                .frame(Frame::NONE)
                .show_inside(ui, |ui| {
                    ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            // Room for the scroll bar.
                            ui.set_max_width(ui.available_width() - 14.0);
                            if self.agent.items.is_empty() {
                                self.suggestions(ui);
                            } else {
                                self.transcript(ui);
                            }
                        });
                });
        });
    }

    fn agent_header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Advanced").size(TITLE).strong());
            badge(ui, "AI agent", pal().accent);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(!self.agent.items.is_empty(), egui::Button::new("New chat"))
                    .clicked()
                {
                    self.agent.reset();
                }
                if ui.button("Connection").clicked() {
                    self.agent.show_connection = !self.agent.show_connection;
                }
                // A conversation keeps the model it started with.
                let fresh = self.agent.chat.is_none();
                let (mut model, mut effort) = (
                    self.agent_model().to_owned(),
                    self.agent_effort().to_owned(),
                );
                let before = (model.clone(), effort.clone());
                ui.add_enabled_ui(fresh, |ui| {
                    egui::ComboBox::from_id_salt("agent-effort")
                        .width(84.0)
                        .selected_text(&effort)
                        .show_ui(ui, |ui| {
                            for e in ptk_agent::EFFORTS {
                                ui.selectable_value(&mut effort, e.to_owned(), e);
                            }
                        })
                        .response
                        .on_hover_text("How thoroughly it thinks. Higher costs more tokens.")
                        .on_disabled_hover_text("Start a new chat to change this");
                    let name = ptk_agent::MODELS
                        .iter()
                        .find(|m| m.0 == model)
                        .map_or("", |m| m.1);
                    egui::ComboBox::from_id_salt("agent-model")
                        .width(110.0)
                        .selected_text(name)
                        .show_ui(ui, |ui| {
                            for (id, name) in ptk_agent::MODELS {
                                ui.selectable_value(&mut model, id.to_owned(), name);
                            }
                        })
                        .response
                        .on_disabled_hover_text("Start a new chat to change this");
                });
                if (model.as_str(), effort.as_str()) != (before.0.as_str(), before.1.as_str()) {
                    self.app_settings.agent_model = Some(model);
                    self.app_settings.agent_effort = Some(effort);
                }
            });
        });
    }

    fn connection_card(&mut self, ui: &mut Ui) {
        let mut recheck = false;
        card(ui, |ui| {
            widgets::card_title(ui, "Connect to the Claude API");
            match &self.agent.connection {
                Connection::Ready(_, source) => {
                    ui.label(RichText::new(format!("✔ {}", source.label())).color(pal().success));
                }
                Connection::Failed(e) => {
                    ui.label(RichText::new(e).color(pal().danger));
                }
                Connection::Unchecked | Connection::Checking(_) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Looking for a key or a sign-in…");
                    });
                }
                Connection::Missing => hint(
                    ui,
                    "The agent needs access to the Claude API. Usage is billed to your own Claude Console account.",
                ),
            }
            ui.add_space(10.0);
            ui.label(RichText::new("Sign in with the browser").strong());
            hint(
                ui,
                "Install Anthropic's command-line tool, run the second line in Terminal, then choose Check again. No key to keep.",
            );
            code_block(ui, "brew install anthropics/tap/ant\nant auth login");
            ui.add_space(10.0);
            ui.label(RichText::new("Or use an API key").strong());
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.agent.key)
                        .password(true)
                        .hint_text(RichText::new("sk-ant-…").color(pal().text_faint))
                        .desired_width(320.0),
                );
                let filled = !self.agent.key.trim().is_empty();
                if primary(ui, filled, "Save key").clicked() {
                    match ptk_agent::save_key(&self.agent.key) {
                        Ok(()) => recheck = true,
                        Err(e) => self.agent.connection = Connection::Failed(e),
                    }
                    self.agent.key.clear();
                }
                ui.hyperlink_to("Create a key", KEYS_URL);
            });
            hint(
                ui,
                "The key is kept in the system's keychain, not in a file or a project.",
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Check again").clicked() {
                    recheck = true;
                }
                if matches!(
                    self.agent.connection,
                    Connection::Ready(_, Source::SavedKey)
                ) && ui.button("Remove key").clicked()
                {
                    match ptk_agent::forget_key() {
                        Ok(()) => recheck = true,
                        Err(e) => self.agent.connection = Connection::Failed(e),
                    }
                }
            });
        });
        ui.add_space(14.0);
        card(ui, |ui| {
            widgets::card_title(ui, "What is sent");
            hint(
                ui,
                "Your messages, and the parts of the project and the game that the agent reads, go to Anthropic's API. The game as a whole stays on this computer, and the game folder is never changed.",
            );
        });
        if recheck {
            self.agent.reset();
            self.agent.show_connection = false;
            self.check_connection(ui.ctx());
        }
    }

    fn other_project(&mut self, ui: &mut Ui) {
        let name = self
            .agent
            .chat
            .as_ref()
            .and_then(|c| c.project.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        ui.horizontal(|ui| {
            if primary(ui, true, "New chat for this project").clicked() {
                self.agent.reset();
            }
            hint(ui, &format!("This conversation belongs to {name}."));
        });
    }

    fn suggestions(&mut self, ui: &mut Ui) {
        ui.add_space((ui.available_height() * 0.22).max(8.0));
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("What should we get running?").size(TITLE).strong());
            hint(ui, "It can study the game's files, fix the project and run exports. It asks before every change.");
        });
        ui.add_space(14.0);
        for (title, text) in [
            (
                "Find out why my export fails",
                "Run the export for this computer, find out why it fails, and fix it.",
            ),
            (
                "Work out the engine and file formats",
                "Work out which engine this game uses and how its data files are built. Tell me what that means for porting it.",
            ),
            (
                "Plan the port",
                "Look at the game and the project, and tell me what stands between it and running on this computer.",
            ),
        ] {
            let width = ui.available_width().min(520.0);
            ui.vertical_centered(|ui| {
                if ui
                    .add(egui::Button::new(title).min_size(vec2(width, 40.0)))
                    .clicked()
                {
                    self.agent.input = text.into();
                }
            });
        }
    }

    fn transcript(&mut self, ui: &mut Ui) {
        let mut decision = None;
        let mut auto_edits = false;
        let last = self.agent.items.len().saturating_sub(1);
        let running = self.agent.running;
        for (i, item) in self.agent.items.iter_mut().enumerate() {
            ui.push_id(i, |ui| match item {
                Item::User(t) => user_bubble(ui, t),
                Item::Text(t) => {
                    markdown(ui, t);
                    if !(running && i == last) && ui.small_button("Copy").clicked() {
                        ui.ctx().copy_text(t.clone());
                    }
                }
                Item::Note(t) => {
                    text(ui, t, FontId::proportional(BODY_SM + 0.5), pal().text_muted);
                }
                Item::Problem(t) => {
                    text(
                        ui,
                        &format!("⚠ {t}"),
                        FontId::proportional(BODY),
                        pal().warning,
                    );
                }
                Item::Tool(t) => match tool_card(ui, t) {
                    Some(Choice::Allow) => decision = Some((t.id.clone(), true)),
                    Some(Choice::AllowEdits) => {
                        decision = Some((t.id.clone(), true));
                        auto_edits = true;
                    }
                    Some(Choice::Deny) => decision = Some((t.id.clone(), false)),
                    None => {}
                },
            });
            ui.add_space(6.0);
        }
        if running && !self.agent.asking() {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0).color(pal().accent));
                ui.label(
                    RichText::new("Working…")
                        .size(BODY_SM)
                        .color(pal().text_muted),
                );
            });
        }
        if let Some((id, allow)) = decision {
            if auto_edits {
                self.agent.mode = Mode::AutoEdits;
            }
            if let Some(t) = self.agent.tool(&id) {
                t.state = ToolState::Running;
            }
            if let Some(c) = &self.agent.chat {
                c.agent.set_mode(self.agent.mode);
                c.agent.decide(&id, allow);
            }
        }
    }

    /// The message box: the text, then modes, tokens and Send or Stop.
    fn composer(&mut self, ui: &mut Ui) {
        let mut send = false;
        Frame::new()
            .fill(pal().card)
            .stroke(Stroke::new(1.0_f32, pal().border_strong))
            .corner_radius(CornerRadius::same(pal().card_radius))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    let font = FontId::proportional(BODY + 0.5);
                    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
                        let job = LayoutJob::simple(buf.as_str().to_owned(), font.clone(), pal().text, wrap);
                        bidi::arrange(ui.fonts_mut(|f| f.layout_job(job)), wrap)
                    };
                    let edit = TextEdit::multiline(&mut self.agent.input)
                        .id_salt("agent-input")
                        .hint_text(RichText::new("Ask the agent, or describe what does not work").color(pal().text_faint))
                        .desired_width(f32::INFINITY)
                        .desired_rows(2)
                        .frame(false)
                        .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter))
                        .layouter(&mut layouter);
                    let r = ScrollArea::vertical()
                        .id_salt("agent-input-scroll")
                        .max_height(160.0)
                        .show(ui, |ui| ui.add(edit))
                        .inner;
                    if r.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none()) {
                        send = true;
                    }
                    ui.horizontal(|ui| {
                        let mut mode = self.agent.mode;
                        for (m, name, tip) in [
                            (Mode::ReadOnly, "Read only", "Looks and explains; changes nothing"),
                            (Mode::Ask, "Ask first", "Asks before every change, export and command"),
                            (Mode::AutoEdits, "Auto edits", "Edits project files without asking; exports and commands still ask"),
                        ] {
                            ui.selectable_value(&mut mode, m, RichText::new(name).size(BODY_SM))
                                .on_hover_text(tip);
                        }
                        if mode != self.agent.mode {
                            self.agent.mode = mode;
                            if let Some(c) = &self.agent.chat {
                                c.agent.set_mode(mode);
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self.agent.running {
                                if ui.button("Stop").clicked()
                                    && let Some(c) = &self.agent.chat
                                {
                                    c.agent.stop();
                                }
                            } else if primary(ui, !self.agent.input.trim().is_empty(), "Send").clicked() {
                                send = true;
                            }
                            let (input, cached, output) = self.agent.tokens;
                            if input + cached + output > 0 {
                                ui.label(
                                    RichText::new(format!("{} in · {} out", thousands(input + cached), thousands(output)))
                                        .size(BODY_SM)
                                        .color(pal().text_faint),
                                )
                                .on_hover_text(format!(
                                    "Tokens in this conversation.\nNew input: {input}\nFrom the cache (cheaper): {cached}\nOutput: {output}"
                                ));
                            }
                        });
                    });
                });
            });
        if send {
            self.send_to_agent(ui.ctx());
        }
    }
}

enum Choice {
    Allow,
    AllowEdits,
    Deny,
}

fn tool_card(ui: &mut Ui, t: &mut ToolItem) -> Option<Choice> {
    let mut choice = None;
    let asking = matches!(t.state, ToolState::Asking(_));
    let (mark, color) = match t.state {
        ToolState::Running => ("●", pal().accent),
        ToolState::Asking(_) => ("●", pal().warning),
        ToolState::Ok => ("●", pal().success),
        ToolState::Failed => ("●", pal().danger),
    };
    let body = |ui: &mut Ui, t: &mut ToolItem, choice: &mut Option<Choice>| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(RichText::new(mark).color(color).size(11.0));
            ui.label(RichText::new(&t.action).strong());
            let one_line: String = t
                .subject
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(110)
                .collect();
            ui.add(
                egui::Label::new(
                    RichText::new(one_line)
                        .monospace()
                        .size(BODY_SM)
                        .color(pal().text_muted),
                )
                .truncate(),
            );
        });
        if asking {
            if !t.reason.is_empty() {
                text(ui, &t.reason, FontId::proportional(BODY), pal().text);
            }
            if !t.detail.is_empty() {
                ScrollArea::vertical()
                    .id_salt(("detail", &t.id))
                    .max_height(280.0)
                    .show(ui, |ui| diff_block(ui, &t.detail));
            }
            let ToolState::Asking(risk) = t.state else {
                return;
            };
            let runs_command = t.action == "Run";
            if runs_command {
                hint(
                    ui,
                    if COMMANDS_SANDBOXED {
                        "Runs without network access and can write only inside the project."
                    } else {
                        "Runs with your user account's permissions."
                    },
                );
            }
            ui.horizontal(|ui| {
                if primary(
                    ui,
                    true,
                    if risk == Risk::Edit {
                        "Allow edit"
                    } else {
                        "Allow once"
                    },
                )
                .clicked()
                {
                    *choice = Some(Choice::Allow);
                }
                if risk == Risk::Edit && ui.button("Allow all edits").clicked() {
                    *choice = Some(Choice::AllowEdits);
                }
                if ui.button("Decline").clicked() {
                    *choice = Some(Choice::Deny);
                }
            });
            return;
        }
        let summary: String = t
            .output
            .lines()
            .find(|l| l.trim().len() > 1)
            .unwrap_or("")
            .chars()
            .take(130)
            .collect();
        if t.open {
            if !t.detail.is_empty() {
                diff_block(ui, &t.detail);
            }
            ScrollArea::vertical()
                .id_salt(("output", &t.id))
                .max_height(320.0)
                .show(ui, |ui| code_block(ui, &t.output));
        } else if !summary.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(19.0);
                let c = if t.state == ToolState::Failed {
                    pal().danger
                } else {
                    pal().text_faint
                };
                ui.add(
                    egui::Label::new(RichText::new(summary).monospace().size(12.0).color(c))
                        .truncate(),
                );
            });
        }
        if !t.output.is_empty() && t.state != ToolState::Running {
            ui.horizontal(|ui| {
                ui.add_space(19.0);
                let label = if t.open {
                    "Hide details"
                } else {
                    "Show details"
                };
                if ui
                    .add(
                        egui::Label::new(RichText::new(label).size(12.0).color(pal().accent))
                            .sense(egui::Sense::click()),
                    )
                    .clicked()
                {
                    t.open = !t.open;
                }
            });
        }
    };
    if asking {
        Frame::new()
            .fill(pal().card)
            .stroke(Stroke::new(1.0_f32, pal().warning))
            .corner_radius(CornerRadius::same(RADIUS_SM + 4))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                body(ui, t, &mut choice);
            });
    } else {
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.spacing_mut().interact_size.y = 18.0;
            body(ui, t, &mut choice);
        });
    }
    choice
}

fn user_bubble(ui: &mut Ui, t: &str) {
    Frame::new()
        .fill(pal().hover)
        .corner_radius(CornerRadius::same(RADIUS_SM + 4))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            text(ui, t, FontId::proportional(BODY + 0.5), pal().text);
        });
}

/// A paragraph that may contain right-to-left text.
fn text(ui: &mut Ui, t: &str, font: FontId, color: Color32) {
    let job = LayoutJob::simple(t.to_owned(), font, color, ui.available_width());
    job_label(ui, job);
}

fn job_label(ui: &mut Ui, mut job: LayoutJob) {
    let width = ui.available_width();
    job.wrap.max_width = width;
    let rtl = bidi::has_rtl(&job.text);
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    // Selection highlights assume left-to-right rows.
    ui.add(egui::Label::new(bidi::arrange(galley, width)).selectable(!rtl));
}

fn code_block(ui: &mut Ui, code: &str) {
    mono(ui, code, |_| pal().text);
}

/// Added lines green, removed lines red.
fn diff_block(ui: &mut Ui, code: &str) {
    mono(ui, code, |l| match l.as_bytes().first() {
        Some(b'+') => pal().success,
        Some(b'-') => pal().danger,
        _ => pal().text,
    });
}

fn mono(ui: &mut Ui, code: &str, color: impl Fn(&str) -> Color32) {
    Frame::new()
        .fill(pal().track)
        .corner_radius(CornerRadius::same(RADIUS_SM))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut job = LayoutJob::default();
            job.wrap.max_width = ui.available_width();
            let code = code.trim_end();
            for (i, l) in code.split('\n').enumerate() {
                if i > 0 {
                    job.append("\n", 0.0, TextFormat::default());
                }
                job.append(
                    l,
                    0.0,
                    TextFormat::simple(FontId::monospace(12.5), color(l)),
                );
            }
            let galley = ui.fonts_mut(|f| f.layout_job(job));
            ui.add(egui::Label::new(galley).selectable(true));
        });
}

/// The Markdown the agent is asked to keep to: headings, lists, bold,
/// inline code and code blocks.
fn markdown(ui: &mut Ui, source: &str) {
    for block in blocks(source) {
        match block {
            Block::Code(c) => code_block(ui, &c),
            Block::Heading(t) => job_label(ui, inline(&t, HEADING, true)),
            Block::Line(t) => job_label(ui, inline(&t, BODY + 0.5, false)),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Block {
    Heading(String),
    Line(String),
    Code(String),
}

fn blocks(source: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut code: Option<String> = None;
    for line in source.lines() {
        let t = line.trim_start();
        if t.starts_with("```") {
            match code.take() {
                Some(c) => out.push(Block::Code(c)),
                None => code = Some(String::new()),
            }
        } else if let Some(c) = &mut code {
            if !c.is_empty() {
                c.push('\n');
            }
            c.push_str(line);
        } else if t.is_empty() {
        } else if t.starts_with('#') && t.trim_start_matches('#').starts_with(' ') {
            out.push(Block::Heading(t.trim_start_matches('#').trim().to_owned()));
        } else if let Some(item) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            let indent = "    ".repeat((line.len() - t.len()) / 2);
            out.push(Block::Line(format!("{indent}•  {item}")));
        } else {
            out.push(Block::Line(t.to_owned()));
        }
    }
    if let Some(c) = code {
        out.push(Block::Code(c)); // still being written
    }
    out
}

/// `**bold**` and `` `code` `` inside a line.
fn inline(t: &str, size: f32, strong: bool) -> LayoutJob {
    let mut job = LayoutJob::default();
    let (mut bold, mut code) = (false, false);
    let mut rest = t;
    while !rest.is_empty() {
        let next = if code {
            rest.find('`')
        } else {
            [rest.find("**"), rest.find('`')]
                .into_iter()
                .flatten()
                .min()
        };
        let (plain, after) = rest.split_at(next.unwrap_or(rest.len()));
        if !plain.is_empty() {
            let mut f = if code {
                TextFormat::simple(FontId::monospace(size - 1.0), pal().text)
            } else {
                TextFormat::simple(FontId::proportional(size), pal().text)
            };
            // A background is drawn where left-to-right text would be.
            if code && !bidi::has_rtl(t) {
                f.background = pal().track;
            }
            if bold && !strong {
                f.color = pal().accent;
            }
            job.append(plain, 0.0, f);
        }
        rest = if after.starts_with("**") && !code {
            bold = !bold;
            &after[2..]
        } else if !after.is_empty() {
            code = !code;
            &after[1..]
        } else {
            ""
        };
    }
    job
}

fn thousands(n: i64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.2}M", n as f64 / 1e6),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_blocks() {
        assert_eq!(
            blocks("## Found\nText\n\n- one\n  - two\n```sh\nls\n\nfile a\n```\nend"),
            vec![
                Block::Heading("Found".into()),
                Block::Line("Text".into()),
                Block::Line("•  one".into()),
                Block::Line("    •  two".into()),
                Block::Code("ls\n\nfile a".into()),
                Block::Line("end".into()),
            ]
        );
        assert_eq!(blocks("```\nhalf"), vec![Block::Code("half".into())]);
    }

    #[test]
    fn inline_markup_is_removed() {
        assert_eq!(inline("a **b** `c**d` e", 14.0, false).text, "a b c**d e");
        assert_eq!(
            inline("open ** and `tick", 14.0, false).text,
            "open  and tick"
        );
    }

    #[test]
    fn events_build_the_transcript() {
        let mut p = AgentPanel {
            running: true,
            ..Default::default()
        };
        p.apply(Event::Text("Hel".into()));
        p.apply(Event::Text("lo".into()));
        p.apply(Event::BlockEnd);
        p.apply(Event::ToolStart {
            id: "1".into(),
            action: "Edit".into(),
            subject: "project/a".into(),
            detail: "+ x".into(),
        });
        assert!(p.busy());
        p.apply(Event::Approval {
            id: "1".into(),
            risk: Risk::Edit,
            reason: String::new(),
        });
        assert!(!p.busy(), "waiting for the user");
        p.apply(Event::ToolEnd {
            id: "1".into(),
            ok: true,
            output: "done".into(),
        });
        assert_eq!(
            p.apply(Event::Changed("ptk.json".into())).as_deref(),
            Some("ptk.json")
        );
        p.apply(Event::Done(End::Failed("no".into())));
        assert!(!p.running);
        assert!(matches!(&p.items[0], Item::Text(t) if t == "Hello"));
        assert!(matches!(&p.items[1], Item::Tool(t) if t.state == ToolState::Ok));
        assert!(matches!(&p.items[2], Item::Problem(_)));
    }
}
