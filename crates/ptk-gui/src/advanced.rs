//! The Advanced page: a Claude agent working on a copy of the open game.
//!
//! The agent runs as its own process ([`ptk_core::agent::AgentClient`]); its
//! events arrive as [`Msg::Agent`] through the app's message channel.

use std::path::PathBuf;
use std::time::Duration;

use eframe::egui::{self, RichText, ScrollArea, Ui};
use ptk_core::agent::{AgentClient, AgentCmd, AgentEvent, ChangedFile, MODELS, Mode};
use ptk_core::secrets::{self, KeySource};

use crate::app::{App, Msg, ToastKind};
use crate::theme::*;
use crate::widgets::{self, badge, card, card_title, hint, page_header, primary};

/// One line of the conversation.
#[derive(Clone, Debug)]
pub enum Entry {
    User {
        text: String,
        attachments: Vec<String>,
    },
    Assistant(String),
    Tool {
        id: String,
        name: String,
        summary: String,
        error: Option<String>,
    },
    Notice {
        text: String,
        kind: ToastKind,
    },
    Plan(String),
}

/// An approval the agent waits for.
#[derive(Clone, Debug)]
pub struct Pending {
    pub id: String,
    pub plan: bool,
    pub tool: String,
    pub summary: String,
    pub preview: String,
    pub reason: String,
    pub feedback: String,
}

#[derive(Default)]
pub struct AgentUi {
    pub client: Option<AgentClient>,
    pub mode: Mode,
    pub model: String,
    pub entries: Vec<Entry>,
    pub streaming: String,
    pub pending: Option<Pending>,
    pub input: String,
    pub attachments: Vec<PathBuf>,
    pub session: Option<PathBuf>,
    pub ready: bool,
    pub running: bool,
    pub cost: f64,
    pub changes: Vec<ChangedFile>,
    pub diff: String,
    pub skills: Vec<String>,
    pub skill_name: String,
    pub key_input: String,
    pub budget_input: String,
    pub setup: Option<ptk_core::doctor::Check>,
    pub untracked_big: u64,
    pub git: bool,
}

impl AgentUi {
    pub fn active(&self) -> bool {
        self.client.is_some()
    }

    fn notice(&mut self, text: impl Into<String>, kind: ToastKind) {
        self.entries.push(Entry::Notice {
            text: text.into(),
            kind,
        });
    }

    /// Applies an event from the agent; returns a toast for the app, if any.
    pub fn on_event(&mut self, event: AgentEvent) -> Option<(String, ToastKind)> {
        match event {
            AgentEvent::Hello { .. } | AgentEvent::Unknown | AgentEvent::Thinking { .. } => {}
            AgentEvent::Ready {
                root,
                mode,
                model,
                skills,
                untracked_big,
                git,
                ..
            } => {
                self.ready = true;
                self.session = Some(root);
                self.mode = mode;
                self.model = model;
                self.skills = skills;
                self.untracked_big = untracked_big;
                self.git = git;
                self.notice(
                    "Session ready: the agent works on a copy of the game.",
                    ToastKind::Ok,
                );
            }
            AgentEvent::Refused { reason } => {
                self.notice(reason.clone(), ToastKind::Error);
                self.client = None;
                return Some((reason, ToastKind::Error));
            }
            AgentEvent::TextDelta { text } => self.streaming.push_str(&text),
            AgentEvent::Text { text } => {
                self.streaming.clear();
                self.entries.push(Entry::Assistant(text));
            }
            AgentEvent::ToolUse { id, name, summary } => {
                if !self.streaming.is_empty() {
                    let text = std::mem::take(&mut self.streaming);
                    self.entries.push(Entry::Assistant(text));
                }
                self.entries.push(Entry::Tool {
                    id,
                    name,
                    summary,
                    error: None,
                });
            }
            AgentEvent::ToolResult {
                id,
                is_error,
                preview,
            } if is_error => {
                for e in self.entries.iter_mut().rev() {
                    if let Entry::Tool { id: tid, error, .. } = e
                        && *tid == id
                    {
                        *error = Some(preview.lines().take(6).collect::<Vec<_>>().join("\n"));
                        break;
                    }
                }
            }
            AgentEvent::ToolResult { .. } => {}
            AgentEvent::PermissionRequest {
                id,
                tool,
                summary,
                preview,
                reason,
            } => {
                self.pending = Some(Pending {
                    id,
                    plan: false,
                    tool,
                    summary,
                    preview,
                    reason,
                    feedback: String::new(),
                });
            }
            AgentEvent::Plan { id, markdown } => {
                self.entries.push(Entry::Plan(markdown.clone()));
                self.pending = Some(Pending {
                    id,
                    plan: true,
                    tool: "Plan".into(),
                    summary: String::new(),
                    preview: markdown,
                    reason: String::new(),
                    feedback: String::new(),
                });
            }
            AgentEvent::TurnDone {
                cost_usd,
                is_error,
                subtype,
                changed,
                ..
            } => {
                self.running = false;
                self.pending = None;
                if !self.streaming.is_empty() {
                    let text = std::mem::take(&mut self.streaming);
                    self.entries.push(Entry::Assistant(text));
                }
                if let Some(c) = cost_usd {
                    self.cost = c.max(self.cost);
                }
                if is_error {
                    self.notice(
                        format!("The turn ended early ({subtype})."),
                        ToastKind::Error,
                    );
                } else if changed {
                    self.notice("Turn saved: you can undo it.", ToastKind::Info);
                }
                return changed.then(|| ("refresh".into(), ToastKind::Info));
            }
            AgentEvent::Mode { mode } => self.mode = mode,
            AgentEvent::Undone { what } => {
                self.notice(format!("Undone: {what}"), ToastKind::Ok);
                return Some((format!("Undone: {what}"), ToastKind::Ok));
            }
            AgentEvent::PatchSaved {
                path,
                files,
                binary_skipped,
            } => {
                let mut text = format!("Patch saved: {} ({} file(s))", path.display(), files.len());
                if !binary_skipped.is_empty() {
                    text.push_str(&format!(
                        ". Not in the patch (binary): {}",
                        binary_skipped.join(", ")
                    ));
                }
                self.notice(text.clone(), ToastKind::Ok);
                return Some(("Patch saved".into(), ToastKind::Ok));
            }
            AgentEvent::SkillSaved { path } => {
                self.notice(format!("Skill saved: {}", path.display()), ToastKind::Ok);
                return Some(("Skill saved".into(), ToastKind::Ok));
            }
            AgentEvent::Changes { files, diff } => {
                self.changes = files;
                self.diff = diff;
            }
            AgentEvent::Attached { .. } => {}
            AgentEvent::Error { message, fatal } => {
                self.notice(message.clone(), ToastKind::Error);
                if fatal {
                    self.running = false;
                }
                return Some((message, ToastKind::Error));
            }
            AgentEvent::Stopped => {
                self.client = None;
                self.ready = false;
                self.running = false;
                self.pending = None;
            }
        }
        None
    }
}

fn mode_options() -> [(Mode, &'static str, egui::Color32); 3] {
    [
        (Mode::Auto, "Auto", pal().accent),
        (Mode::Manual, "Manual", pal().accent),
        (Mode::Plan, "Plan", pal().accent),
    ]
}

impl App {
    pub fn on_agent_event(&mut self, event: AgentEvent) {
        if let Some((text, kind)) = self.agent.on_event(event) {
            if text == "refresh" {
                self.agent_send(AgentCmd::Changes);
            } else if kind != ToastKind::Info {
                self.notify(text, kind);
            }
        }
    }

    fn agent_send(&mut self, cmd: AgentCmd) {
        let Some(client) = self.agent.client.as_mut() else {
            return;
        };
        if let Err(e) = client.send(&cmd) {
            self.notify(format!("The agent did not answer: {e}"), ToastKind::Error);
            self.agent.client = None;
            self.agent.ready = false;
        }
    }

    pub fn start_agent(&mut self, ctx: &egui::Context, resume: Option<PathBuf>) {
        let Some(project) = &self.project else { return };
        let dir = project.dir.clone();
        let game = match ptk_core::convert::game_for(&dir, None) {
            Ok(g) => g,
            Err(e) if resume.is_none() => return self.notify(e.to_string(), ToastKind::Error),
            Err(_) => PathBuf::new(),
        };
        let manifest = project.manifest.clone();
        let tx = self.sender();
        let repaint = ctx.clone();
        let client = AgentClient::start(move |e| {
            let _ = tx.send(Msg::Agent(e));
            repaint.request_repaint();
        });
        let mut client = match client {
            Ok(c) => c,
            Err(e) => return self.notify(e.to_string(), ToastKind::Error),
        };
        let budget = self
            .agent
            .budget_input
            .trim()
            .parse::<f64>()
            .ok()
            .or(self.app_settings.agent_budget_usd);
        let cmd = AgentCmd::Start {
            game,
            project: Some(dir),
            session: resume,
            mode: self.agent.mode,
            model: if self.agent.model.is_empty() {
                self.app_settings.agent_model()
            } else {
                self.agent.model.clone()
            },
            budget_usd: budget,
            content_license: manifest.game.content_license.clone(),
            engine: manifest.game.engine.clone(),
        };
        if let Err(e) = client.send(&cmd) {
            return self.notify(e.to_string(), ToastKind::Error);
        }
        let keep_mode = self.agent.mode;
        self.agent = crate::advanced::AgentUi {
            client: Some(client),
            mode: keep_mode,
            model: self.agent.model.clone(),
            budget_input: self.agent.budget_input.clone(),
            ..Default::default()
        };
        self.agent.notice(
            "Starting: copying the game into a session folder…",
            ToastKind::Info,
        );
    }

    fn stop_agent(&mut self) {
        if let Some(mut c) = self.agent.client.take() {
            c.stop(Duration::from_secs(3));
        }
        self.agent.ready = false;
        self.agent.running = false;
        self.agent.pending = None;
    }

    fn send_message(&mut self) {
        let text = self.agent.input.trim().to_owned();
        if text.is_empty() && self.agent.attachments.is_empty() {
            return;
        }
        let attachments = std::mem::take(&mut self.agent.attachments);
        self.agent.entries.push(Entry::User {
            text: text.clone(),
            attachments: attachments
                .iter()
                .map(|p| {
                    p.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect(),
        });
        self.agent.input.clear();
        self.agent.running = true;
        self.agent_send(AgentCmd::Message { text, attachments });
    }

    fn answer(&mut self, allow: bool, always: bool, mode: Option<Mode>) {
        let Some(p) = self.agent.pending.take() else {
            return;
        };
        let reason =
            (!allow && !p.feedback.trim().is_empty()).then(|| p.feedback.trim().to_owned());
        if let Some(m) = mode {
            self.agent.mode = m;
        }
        self.agent_send(AgentCmd::Permission {
            id: p.id,
            allow,
            always,
            mode,
            reason,
            interrupt: false,
        });
    }

    /// Files dropped on the window while this page is open are attached.
    pub fn attach_dropped(&mut self, paths: &[PathBuf]) {
        for p in paths.iter().filter(|p| p.is_file()) {
            if !self.agent.attachments.contains(p) {
                self.agent.attachments.push(p.clone());
            }
        }
    }

    pub fn advanced_page(&mut self, ui: &mut Ui) {
        page_header(
            ui,
            "Advanced",
            "A Claude agent diagnoses failed exports, fixes the game copy, analyses formats and tries again. Your original files are never changed.",
        );
        if self.project.is_none() {
            card(ui, |ui| hint(ui, "Open a project to start a session."));
            return;
        }
        if secrets::key_source() == KeySource::Missing
            || !self.agent.active() && self.agent.setup.is_none() && self.agent_needs_setup()
        {
            self.agent_settings_card(ui);
            ui.add_space(14.0);
        }
        self.agent_toolbar(ui);
        ui.add_space(12.0);
        let w = ui.available_width();
        let side = if w > 980.0 { 300.0 } else { 0.0 };
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(w - side - if side > 0.0 { 18.0 } else { 0.0 });
                self.conversation(ui);
                ui.add_space(10.0);
                if self.agent.pending.is_some() {
                    self.approval_card(ui);
                    ui.add_space(10.0);
                }
                self.composer(ui);
            });
            if side > 0.0 {
                ui.add_space(18.0);
                ui.vertical(|ui| {
                    ui.set_width(side);
                    self.session_side(ui);
                });
            }
        });
        if side == 0.0 {
            ui.add_space(14.0);
            self.session_side(ui);
        }
    }

    fn agent_needs_setup(&self) -> bool {
        self.doctor
            .as_ref()
            .and_then(|d| d.iter().find(|c| c.name == "Advanced agent"))
            .is_some_and(|c| c.status != ptk_core::doctor::Status::Ok)
    }

    /// API key, model and budget (also on Settings → Advanced).
    pub fn agent_settings_card(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            card_title(ui, "Set up Advanced mode");
            hint(
                ui,
                "The agent uses your own Anthropic API key and is billed to your account. On macOS the key is kept in your login Keychain, never in a file.",
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label("API key");
                match secrets::key_source() {
                    KeySource::Environment => {
                        badge(ui, "from ANTHROPIC_API_KEY", pal().success);
                    }
                    KeySource::Keychain => {
                        badge(ui, "saved in Keychain", pal().success);
                        if ui.button("Remove").clicked() {
                            match secrets::delete_api_key() {
                                Ok(()) => self.notify("Key removed".into(), ToastKind::Ok),
                                Err(e) => self.notify(e.to_string(), ToastKind::Error),
                            }
                        }
                    }
                    KeySource::Missing => {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.agent.key_input)
                                .password(true)
                                .hint_text("sk-ant-…")
                                .desired_width(300.0),
                        );
                        let can = secrets::can_store() && !self.agent.key_input.trim().is_empty();
                        if primary(ui, can, "Save to Keychain").clicked() {
                            let key = std::mem::take(&mut self.agent.key_input);
                            match secrets::store_api_key(&key) {
                                Ok(()) => self.notify(
                                    format!("Key saved ({})", secrets::masked(key.trim())),
                                    ToastKind::Ok,
                                ),
                                Err(e) => self.notify(e.to_string(), ToastKind::Error),
                            }
                        }
                    }
                }
            });
            if !secrets::can_store() {
                hint(
                    ui,
                    "On this platform, set ANTHROPIC_API_KEY before starting Porting Toolkit.",
                );
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label("Default model");
                let mut model = self.app_settings.agent_model();
                egui::ComboBox::from_id_salt("agent-model-default")
                    .selected_text(model_label(&model))
                    .show_ui(ui, |ui| {
                        for (id, label) in MODELS {
                            ui.selectable_value(&mut model, (*id).to_owned(), *label);
                        }
                    });
                if model != self.app_settings.agent_model() {
                    self.app_settings.agent_model = Some(model);
                }
                ui.add_space(12.0);
                ui.label("Budget per session (USD)");
                let mut budget = self
                    .app_settings
                    .agent_budget_usd
                    .map(|b| b.to_string())
                    .unwrap_or_default();
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut budget)
                            .hint_text("no limit")
                            .desired_width(70.0),
                    )
                    .changed()
                {
                    self.app_settings.agent_budget_usd =
                        budget.trim().parse().ok().filter(|b: &f64| *b > 0.0);
                }
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let busy = self.busy.is_some();
                if ui
                    .add_enabled(!busy, egui::Button::new("Install agent components"))
                    .on_hover_text(
                        "Installs claude-agent-sdk into Porting Toolkit's own Python environment",
                    )
                    .clicked()
                {
                    let ctx = ui.ctx().clone();
                    self.spawn(&ctx, "Installing the agent", |_| {
                        Msg::AgentSetup(ptk_core::doctor::agent_check(true))
                    });
                }
                if let Some(c) = &self.agent.setup {
                    let color = match c.status {
                        ptk_core::doctor::Status::Ok => pal().success,
                        ptk_core::doctor::Status::Warn => pal().warning,
                        ptk_core::doctor::Status::Fail => pal().danger,
                    };
                    ui.label(RichText::new(&c.detail).color(color).size(BODY_SM));
                }
            });
        });
    }

    fn agent_toolbar(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                let before = self.agent.mode;
                widgets::segmented(ui, &mut self.agent.mode, &mode_options());
                if self.agent.mode != before && self.agent.ready {
                    let mode = self.agent.mode;
                    self.agent_send(AgentCmd::SetMode { mode });
                }
                ui.add_space(12.0);
                let mut model = if self.agent.model.is_empty() {
                    self.app_settings.agent_model()
                } else {
                    self.agent.model.clone()
                };
                egui::ComboBox::from_id_salt("agent-model")
                    .selected_text(model_label(&model))
                    .show_ui(ui, |ui| {
                        for (id, label) in MODELS {
                            ui.selectable_value(&mut model, (*id).to_owned(), *label);
                        }
                    });
                if model != self.agent.model {
                    self.agent.model = model.clone();
                    if self.agent.ready {
                        self.agent_send(AgentCmd::SetModel { model });
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.agent.active() {
                        if ui.button("End session").clicked() {
                            self.stop_agent();
                        }
                        if self.agent.running && ui.button("■ Stop turn").clicked() {
                            self.agent_send(AgentCmd::Interrupt);
                        }
                    } else {
                        let ok = secrets::key_source() != KeySource::Missing;
                        if primary(ui, ok, "Start session").clicked() {
                            let ctx = ui.ctx().clone();
                            self.start_agent(&ctx, None);
                        }
                        let earlier = self
                            .project
                            .as_ref()
                            .map(|p| ptk_core::agent::sessions(&p.dir))
                            .unwrap_or_default();
                        if let Some(last) = earlier.first().cloned()
                            && ui
                                .add_enabled(ok, egui::Button::new("Resume last"))
                                .on_hover_text(last.display().to_string())
                                .clicked()
                        {
                            let ctx = ui.ctx().clone();
                            self.start_agent(&ctx, Some(last));
                        }
                    }
                    if self.agent.cost > 0.0 {
                        ui.label(
                            RichText::new(format!("${:.2}", self.agent.cost))
                                .color(pal().text_muted),
                        );
                    }
                });
            });
            ui.add_space(4.0);
            hint(ui, self.agent.mode.help());
        });
    }

    fn conversation(&mut self, ui: &mut Ui) {
        let height = (ui.available_height() - 200.0).max(260.0);
        card(ui, |ui| {
            ScrollArea::vertical()
                .id_salt("agent-conversation")
                .max_height(height)
                .min_scrolled_height(height)
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if self.agent.entries.is_empty() {
                        hint(ui, "Start a session, then describe the problem: \"The macOS export fails at the assets step\", \"Port this to the web and fix what breaks\". Attach logs or screenshots with the paperclip or by dropping them on the window.");
                    }
                    for e in &self.agent.entries {
                        entry(ui, e);
                        ui.add_space(8.0);
                    }
                    if !self.agent.streaming.is_empty() {
                        ui.label(RichText::new(&self.agent.streaming).color(pal().text));
                    }
                    if self.agent.running && self.agent.pending.is_none() {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new("Working…").color(pal().text_muted));
                        });
                    }
                });
        });
    }

    fn approval_card(&mut self, ui: &mut Ui) {
        let Some(p) = self.agent.pending.as_mut() else {
            return;
        };
        let plan = p.plan;
        let mut choice: Option<(bool, bool, Option<Mode>)> = None;
        egui::Frame::new()
            .fill(pal().card)
            .stroke(egui::Stroke::new(1.5_f32, pal().warning))
            .corner_radius(egui::CornerRadius::same(RADIUS_LG))
            .inner_margin(egui::Margin::same(CARD_PADDING))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if plan {
                    card_title(ui, "Approve the plan?");
                    hint(ui, "The plan is above. Approve it to let the agent work, or say what to change.");
                } else {
                    ui.horizontal(|ui| {
                        badge(ui, &p.tool, pal().warning);
                        ui.label(RichText::new(&p.summary).strong());
                    });
                    if !p.reason.is_empty() {
                        ui.label(RichText::new(format!("Needs you: {}", p.reason)).color(pal().warning).size(BODY_SM));
                    }
                    ui.add_space(6.0);
                    ScrollArea::vertical().id_salt("approval-preview").max_height(220.0).show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut p.preview.as_str())
                                .code_editor()
                                .desired_width(f32::INFINITY),
                        );
                    });
                }
                ui.add_space(6.0);
                ui.add(
                    egui::TextEdit::singleline(&mut p.feedback)
                        .hint_text(if plan { "What should change (optional)" } else { "Why not (optional, sent to the agent)" })
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if plan {
                        if primary(ui, true, "Approve, Manual").clicked() {
                            choice = Some((true, false, Some(Mode::Manual)));
                        }
                        if ui.button("Approve, Auto").clicked() {
                            choice = Some((true, false, Some(Mode::Auto)));
                        }
                        if ui.button("Keep planning").clicked() {
                            choice = Some((false, false, None));
                        }
                    } else {
                        if primary(ui, true, "Allow").clicked() {
                            choice = Some((true, false, None));
                        }
                        if p.reason.is_empty() && ui.button(format!("Always allow {}", p.tool)).clicked() {
                            choice = Some((true, true, None));
                        }
                        if ui.button("Deny").clicked() {
                            choice = Some((false, false, None));
                        }
                    }
                });
            });
        if let Some((allow, always, mode)) = choice {
            self.answer(allow, always, mode);
        }
    }

    fn composer(&mut self, ui: &mut Ui) {
        let enabled = self.agent.ready && !self.agent.running;
        card(ui, |ui| {
            if !self.agent.attachments.is_empty() {
                let mut remove = None;
                ui.horizontal_wrapped(|ui| {
                    for (i, p) in self.agent.attachments.iter().enumerate() {
                        let name = p.file_name().unwrap_or_default().to_string_lossy();
                        if ui
                            .small_button(format!("📎 {name}  ✕"))
                            .on_hover_text(p.display().to_string())
                            .clicked()
                        {
                            remove = Some(i);
                        }
                    }
                });
                if let Some(i) = remove {
                    self.agent.attachments.remove(i);
                }
                ui.add_space(6.0);
            }
            let edit = ui.add_enabled(
                self.agent.ready,
                egui::TextEdit::multiline(&mut self.agent.input)
                    .hint_text(if self.agent.ready {
                        "Describe the problem or what to do… (⌘↩ to send)"
                    } else {
                        "Start a session first"
                    })
                    .desired_rows(3)
                    .desired_width(f32::INFINITY),
            );
            let send_key = edit.has_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(self.agent.ready, egui::Button::new("📎 Attach files"))
                    .clicked()
                    && let Some(files) = rfd::FileDialog::new().pick_files()
                {
                    self.attach_dropped(&files);
                }
                hint(ui, "or drop files on the window");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if primary(ui, enabled, "Send").clicked() || (enabled && send_key) {
                        self.send_message();
                    }
                });
            });
        });
    }

    fn session_side(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            card_title(ui, "Session");
            match &self.agent.session {
                Some(root) => {
                    ui.label(
                        RichText::new(widgets::display_path(root))
                            .size(BODY_SM)
                            .color(pal().text_muted),
                    );
                    if ui.small_button("Show in Finder").clicked() {
                        let _ = open_folder(root);
                    }
                }
                None => hint(
                    ui,
                    "No session yet. The game is copied into the project's .ptk/agent folder when you start.",
                ),
            }
            if self.agent.ready && !self.agent.git {
                ui.label(
                    RichText::new("git was not found: Undo turn is off.")
                        .color(pal().warning)
                        .size(BODY_SM),
                );
            } else if self.agent.untracked_big > 0 {
                hint(
                    ui,
                    &format!(
                        "{} large file(s) are not covered by Undo.",
                        self.agent.untracked_big
                    ),
                );
            }
            ui.add_space(10.0);
            let idle = self.agent.ready && !self.agent.running;
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(idle && self.agent.git, egui::Button::new("Undo turn"))
                    .clicked()
                {
                    self.agent_send(AgentCmd::UndoTurn);
                }
                if ui
                    .add_enabled(self.agent.ready, egui::Button::new("⟳ Changes"))
                    .clicked()
                {
                    self.agent_send(AgentCmd::Changes);
                }
                if ui
                    .add_enabled(idle && self.agent.git, egui::Button::new("Save as patch"))
                    .on_hover_text("Text changes only, into the project's patches/ folder")
                    .clicked()
                {
                    self.agent_send(AgentCmd::SavePatch { name: None });
                }
            });
            ui.add_space(10.0);
            ui.label(RichText::new("Changed files").strong());
            if self.agent.changes.is_empty() {
                hint(ui, "None yet.");
            }
            for f in self.agent.changes.iter().take(40) {
                ui.horizontal(|ui| {
                    let tag = if f.binary {
                        "bin".to_owned()
                    } else {
                        format!("+{} −{}", f.added, f.removed)
                    };
                    ui.label(
                        RichText::new(tag)
                            .size(BODY_SM)
                            .color(pal().text_muted)
                            .monospace(),
                    );
                    ui.label(RichText::new(&f.path).size(BODY_SM));
                });
            }
            if !self.agent.diff.is_empty() {
                ui.collapsing("Last turn's diff", |ui| {
                    ScrollArea::vertical()
                        .id_salt("agent-diff")
                        .max_height(260.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut self.agent.diff.as_str())
                                    .code_editor()
                                    .desired_width(f32::INFINITY),
                            );
                        });
                });
            }
            ui.add_space(10.0);
            ui.label(RichText::new("Save what worked as a skill").strong());
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.agent.skill_name)
                        .hint_text("e.g. godot-case-paths")
                        .desired_width(170.0),
                );
                if ui
                    .add_enabled(
                        idle && !self.agent.skill_name.trim().is_empty(),
                        egui::Button::new("Save"),
                    )
                    .clicked()
                {
                    let name = std::mem::take(&mut self.agent.skill_name);
                    self.agent.running = true;
                    self.agent_send(AgentCmd::SaveSkill {
                        name,
                        description: String::new(),
                    });
                }
            });
            if !self.agent.skills.is_empty() {
                ui.add_space(8.0);
                hint(ui, &format!("Skills: {}", self.agent.skills.join(", ")));
            }
        });
    }
}

fn model_label(id: &str) -> String {
    MODELS
        .iter()
        .find(|(m, _)| *m == id)
        .map(|(_, l)| (*l).to_owned())
        .unwrap_or_else(|| id.to_owned())
}

fn entry(ui: &mut Ui, e: &Entry) {
    match e {
        Entry::User { text, attachments } => {
            egui::Frame::new()
                .fill(pal().selection)
                .corner_radius(egui::CornerRadius::same(RADIUS_SM))
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.label(RichText::new(text).color(pal().text));
                    if !attachments.is_empty() {
                        ui.label(
                            RichText::new(format!("📎 {}", attachments.join(", ")))
                                .size(BODY_SM)
                                .color(pal().text_muted),
                        );
                    }
                });
        }
        Entry::Assistant(text) => {
            ui.label(RichText::new(text).color(pal().text));
        }
        Entry::Tool {
            name,
            summary,
            error,
            ..
        } => {
            ui.horizontal(|ui| {
                let color = if error.is_some() {
                    pal().danger
                } else {
                    pal().accent
                };
                ui.label(RichText::new("▸").color(color));
                ui.label(RichText::new(short_tool(name)).strong().size(BODY_SM));
                ui.label(
                    RichText::new(summary)
                        .monospace()
                        .size(BODY_SM)
                        .color(pal().text_muted),
                );
            });
            if let Some(err) = error {
                ui.label(
                    RichText::new(err)
                        .monospace()
                        .size(BODY_SM - 1.0)
                        .color(pal().danger),
                );
            }
        }
        Entry::Notice { text, kind } => {
            let color = match kind {
                ToastKind::Ok => pal().success,
                ToastKind::Error => pal().danger,
                ToastKind::Info => pal().text_muted,
            };
            ui.label(RichText::new(text).size(BODY_SM).color(color));
        }
        Entry::Plan(markdown) => {
            egui::Frame::new()
                .stroke(egui::Stroke::new(1.0_f32, pal().border_strong))
                .corner_radius(egui::CornerRadius::same(RADIUS_SM))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.label(RichText::new("Plan").strong().color(pal().accent));
                    ui.label(RichText::new(markdown).color(pal().text));
                });
        }
    }
}

fn short_tool(name: &str) -> &str {
    name.strip_prefix("mcp__ptk__").unwrap_or(name)
}

fn open_folder(path: &std::path::Path) -> std::io::Result<()> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program)
        .arg(path)
        .spawn()
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_build_the_conversation() {
        let mut ui = AgentUi::default();
        ui.on_event(AgentEvent::TextDelta {
            text: "Look".into(),
        });
        ui.on_event(AgentEvent::TextDelta { text: "ing".into() });
        assert_eq!(ui.streaming, "Looking");
        ui.on_event(AgentEvent::ToolUse {
            id: "1".into(),
            name: "mcp__ptk__export".into(),
            summary: "export macos".into(),
        });
        assert!(ui.streaming.is_empty());
        assert!(matches!(&ui.entries[0], Entry::Assistant(t) if t == "Looking"));
        ui.on_event(AgentEvent::ToolResult {
            id: "1".into(),
            is_error: true,
            preview: "boom\nline2".into(),
        });
        assert!(
            matches!(&ui.entries[1], Entry::Tool { error: Some(e), .. } if e.starts_with("boom"))
        );
        ui.on_event(AgentEvent::PermissionRequest {
            id: "7".into(),
            tool: "Bash".into(),
            summary: "curl x".into(),
            preview: "curl x".into(),
            reason: "reaches the network".into(),
        });
        assert_eq!(ui.pending.as_ref().unwrap().id, "7");
        ui.running = true;
        let r = ui.on_event(AgentEvent::TurnDone {
            cost_usd: Some(0.42),
            turns: 2,
            is_error: false,
            subtype: "success".into(),
            changed: true,
        });
        assert!(!ui.running && ui.pending.is_none());
        assert_eq!(ui.cost, 0.42);
        assert_eq!(r.unwrap().0, "refresh");
        ui.on_event(AgentEvent::Plan {
            id: "8".into(),
            markdown: "1. x".into(),
        });
        assert!(ui.pending.as_ref().unwrap().plan);
        ui.on_event(AgentEvent::Stopped);
        assert!(!ui.active() && ui.pending.is_none());
    }

    #[test]
    fn refusal_ends_the_session() {
        let mut ui = AgentUi::default();
        let r = ui.on_event(AgentEvent::Refused {
            reason: "console package".into(),
        });
        assert_eq!(r.unwrap().1, ToastKind::Error);
        assert!(!ui.ready);
    }
}
