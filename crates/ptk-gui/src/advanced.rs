//! The Advanced page: a Claude agent working on a copy of the open game.
//!
//! Laid out like a coding agent's transcript: one column of messages, tool
//! calls as compact rows with their result underneath, approvals as a box of
//! numbered choices above the input, and the mode under the input
//! (Shift+Tab switches it, Esc stops a turn).
//!
//! The agent runs as its own process ([`ptk_core::agent::AgentClient`]); its
//! events arrive as [`Msg::Agent`] through the app's message channel.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, CornerRadius, Frame, Key, Margin, Modifiers, RichText, ScrollArea, Sense,
    Stroke, Ui, pos2, vec2,
};
use ptk_core::agent::{AgentClient, AgentCmd, AgentEvent, ChangedFile, MODELS, Mode};
use ptk_core::secrets::{self, KeySource};

use crate::app::{App, Msg, ToastKind};
use crate::theme::*;
use crate::widgets::{self, badge, card, card_title, hint, primary};

/// Widest the transcript gets, so lines stay readable on big windows.
const TRANSCRIPT_MAX: f32 = 900.0;
/// Width of the bullet column.
const GUTTER: f32 = 18.0;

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
        /// First lines of the result, once it arrived.
        result: Option<String>,
        error: bool,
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
    /// The highlighted choice (0-based).
    pub choice: usize,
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
    pub turn_started: Option<Instant>,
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
    /// Screenshots only: draw as if a session were running.
    pub demo: bool,
}

impl AgentUi {
    pub fn active(&self) -> bool {
        self.client.is_some() || self.demo
    }

    fn notice(&mut self, text: impl Into<String>, kind: ToastKind) {
        self.entries.push(Entry::Notice {
            text: text.into(),
            kind,
        });
    }

    fn flush_stream(&mut self) {
        if !self.streaming.is_empty() {
            let text = std::mem::take(&mut self.streaming);
            self.entries.push(Entry::Assistant(text));
        }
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
                    "Session ready. The agent works on a copy of the game; your files stay as they are.",
                    ToastKind::Info,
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
                self.flush_stream();
                self.entries.push(Entry::Tool {
                    id,
                    name,
                    summary,
                    result: None,
                    error: false,
                });
            }
            AgentEvent::ToolResult {
                id,
                is_error,
                preview,
            } => {
                for e in self.entries.iter_mut().rev() {
                    if let Entry::Tool {
                        id: tid,
                        result,
                        error,
                        ..
                    } = e
                        && *tid == id
                    {
                        *result = Some(result_lines(&preview, if is_error { 6 } else { 2 }));
                        *error = is_error;
                        break;
                    }
                }
            }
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
                    choice: 0,
                });
            }
            AgentEvent::Plan { id, markdown } => {
                self.flush_stream();
                self.entries.push(Entry::Plan(markdown.clone()));
                self.pending = Some(Pending {
                    id,
                    plan: true,
                    tool: "Plan".into(),
                    summary: String::new(),
                    preview: markdown,
                    reason: String::new(),
                    feedback: String::new(),
                    choice: 0,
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
                self.turn_started = None;
                self.pending = None;
                self.flush_stream();
                if let Some(c) = cost_usd {
                    self.cost = c.max(self.cost);
                }
                if is_error {
                    self.notice(
                        format!("The turn ended early ({subtype})."),
                        ToastKind::Error,
                    );
                } else if changed {
                    self.notice(
                        "Changes saved as a turn. Undo turn drops them.",
                        ToastKind::Info,
                    );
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
                self.notice(text, ToastKind::Ok);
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
                    self.turn_started = None;
                }
                return Some((message, ToastKind::Error));
            }
            AgentEvent::Stopped => {
                self.client = None;
                self.ready = false;
                self.running = false;
                self.turn_started = None;
                self.pending = None;
            }
        }
        None
    }

    /// Sample content for screenshots (`ptk-gui --agent-demo chat|approval|plan`).
    pub fn demo(kind: &str) -> AgentUi {
        let mut ui = AgentUi {
            demo: true,
            ready: true,
            git: true,
            mode: Mode::Manual,
            model: ptk_core::agent::DEFAULT_MODEL.into(),
            session: Some(PathBuf::from("proj/.ptk/agent/20261217-101500-3fa2c1")),
            skills: vec![
                "diagnose-export".into(),
                "godot".into(),
                "format-analysis".into(),
            ],
            cost: 0.38,
            ..Default::default()
        };
        ui.notice(
            "Session ready. The agent works on a copy of the game; your files stay as they are.",
            ToastKind::Info,
        );
        ui.entries.push(Entry::User {
            text: "The macOS export fails at the assets step. Can you find out why and fix it?"
                .into(),
            attachments: vec!["export.log".into()],
        });
        ui.entries.push(Entry::Assistant(
            "I'll reproduce the failure first, then read the plugin code at the step that fails."
                .into(),
        ));
        ui.entries.push(Entry::Tool {
            id: "1".into(),
            name: "mcp__ptk__export".into(),
            summary: "export macos-arm64".into(),
            result: Some("exit code 1\nassets: res://ui/Title.png: no such file".into()),
            error: true,
        });
        ui.entries.push(Entry::Tool {
            id: "2".into(),
            name: "Grep".into(),
            summary: "-i title.png game/".into(),
            result: Some("Found 3 matches in 2 files".into()),
            error: false,
        });
        ui.entries.push(Entry::Assistant(
            "The scene loads `res://ui/Title.png`, but the file is `title.png`. Windows ignores the case; macOS does not. I'll fix the two references.".into(),
        ));
        if kind == "plan" {
            ui.mode = Mode::Plan;
            ui.entries.truncate(4);
            let md = "1. Rename the references to `ui/title.png` in `menu.tscn` and `hud.gd`.\n2. Export for macos-arm64 again.\n3. Check the app starts and the title screen loads.";
            ui.entries.push(Entry::Plan(md.into()));
            ui.pending = Some(Pending {
                id: "9".into(),
                plan: true,
                tool: "Plan".into(),
                summary: String::new(),
                preview: md.into(),
                reason: String::new(),
                feedback: String::new(),
                choice: 0,
            });
        } else if kind == "approval" {
            ui.entries.push(Entry::Tool {
                id: "3".into(),
                name: "Edit".into(),
                summary: "game/scenes/menu.tscn".into(),
                result: None,
                error: false,
            });
            ui.pending = Some(Pending {
                id: "7".into(),
                plan: false,
                tool: "Edit".into(),
                summary: "game/scenes/menu.tscn".into(),
                preview: "--- before\n+++ after\n@@ -1 +1 @@\n-[ext_resource path=\"res://ui/Title.png\" type=\"Texture2D\" id=\"3\"]\n+[ext_resource path=\"res://ui/title.png\" type=\"Texture2D\" id=\"3\"]".into(),
                reason: String::new(),
                feedback: String::new(),
                choice: 0,
            });
        } else {
            ui.running = true;
            ui.turn_started = Some(Instant::now() - Duration::from_secs(14));
            ui.entries.push(Entry::Tool {
                id: "3".into(),
                name: "Edit".into(),
                summary: "game/scenes/menu.tscn".into(),
                result: Some("Updated 1 line".into()),
                error: false,
            });
            ui.entries.push(Entry::Tool {
                id: "4".into(),
                name: "mcp__ptk__export".into(),
                summary: "export macos-arm64".into(),
                result: None,
                error: false,
            });
            ui.changes = vec![
                ChangedFile {
                    path: "scenes/menu.tscn".into(),
                    binary: false,
                    added: 1,
                    removed: 1,
                },
                ChangedFile {
                    path: "scripts/hud.gd".into(),
                    binary: false,
                    added: 1,
                    removed: 1,
                },
            ];
        }
        ui
    }
}

fn result_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut out = lines.iter().take(n).copied().collect::<Vec<_>>().join("\n");
    if lines.len() > n {
        out.push_str(&format!("\n… +{} lines", lines.len() - n));
    }
    if out.is_empty() {
        out = "Done".into();
    }
    out
}

/// Color of the mode under the input.
fn mode_color(m: Mode) -> Color32 {
    match m {
        Mode::Auto => pal().purple,
        Mode::Manual => pal().text_muted,
        Mode::Plan => pal().teal,
    }
}

fn mode_line(m: Mode) -> &'static str {
    match m {
        Mode::Auto => "»  auto: edits and commands in the copy run without asking",
        Mode::Manual => "»  manual: every step waits for you",
        Mode::Plan => "»  plan: read-only, ends with a plan",
    }
}

fn next_mode(m: Mode) -> Mode {
    match m {
        Mode::Manual => Mode::Auto,
        Mode::Auto => Mode::Plan,
        Mode::Plan => Mode::Manual,
    }
}

fn tool_title(name: &str) -> String {
    match name.strip_prefix("mcp__ptk__") {
        Some(t) => format!("ptk {t}"),
        None => name.to_owned(),
    }
}

/// What the approval box calls a tool.
fn action_title(tool: &str) -> &'static str {
    match tool {
        "Bash" => "Run command",
        "Write" => "Create file",
        "Edit" | "MultiEdit" => "Edit file",
        "NotebookEdit" => "Edit notebook",
        "WebFetch" | "WebSearch" => "Use the web",
        t if t.starts_with("mcp__ptk__") => "Run Porting Toolkit",
        _ => "Use a tool",
    }
}

/// A round bullet in the gutter, aligned with the first line of text.
fn bullet(ui: &mut Ui, color: Color32, hollow: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(GUTTER, BODY + 6.0), Sense::hover());
    let c = pos2(rect.left() + 5.0, rect.top() + (BODY + 6.0) / 2.0);
    if hollow {
        ui.painter()
            .circle_stroke(c, 3.5, Stroke::new(1.2_f32, color));
    } else {
        ui.painter().circle_filled(c, 3.8, color);
    }
}

/// The elbow that hangs a tool's result under its row.
fn elbow(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(GUTTER + 14.0, BODY_SM + 4.0), Sense::hover());
    let x = rect.left() + GUTTER - 4.0;
    let stroke = Stroke::new(1.0_f32, pal().text_faint);
    let p = ui.painter();
    p.line_segment([pos2(x, rect.top()), pos2(x, rect.center().y)], stroke);
    p.line_segment(
        [pos2(x, rect.center().y), pos2(x + 9.0, rect.center().y)],
        stroke,
    );
}

/// A small rotating star, while a turn runs.
fn spinner_star(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(GUTTER, BODY + 6.0), Sense::hover());
    let c = pos2(rect.left() + 5.0, rect.center().y);
    let t = ui.input(|i| i.time) as f32;
    for k in 0..6 {
        let a = t * 2.4 + k as f32 * std::f32::consts::PI / 3.0;
        let d = vec2(a.cos(), a.sin()) * 5.0;
        ui.painter()
            .line_segment([c - d * 0.25, c + d], Stroke::new(1.6_f32, color));
    }
    ui.ctx().request_repaint_after(Duration::from_millis(50));
}

/// Monospace lines, diff lines tinted.
fn code_block(ui: &mut Ui, text: &str, max_height: f32, salt: &str) {
    Frame::new()
        .fill(pal().page)
        .corner_radius(CornerRadius::same(RADIUS_SM))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::vertical()
                .id_salt(salt)
                .max_height(max_height)
                .show(ui, |ui| {
                    for line in text.lines() {
                        let color = if line.starts_with("+++") || line.starts_with("---") {
                            pal().text_muted
                        } else if line.starts_with('+') {
                            pal().success
                        } else if line.starts_with('-') {
                            pal().danger
                        } else if line.starts_with("@@") {
                            pal().accent
                        } else {
                            pal().text
                        };
                        ui.label(RichText::new(line).monospace().size(12.5).color(color));
                    }
                });
        });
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
            porting_permission: manifest.porting_permission().map(str::to_owned),
            engine: manifest.game.engine.clone(),
        };
        if let Err(e) = client.send(&cmd) {
            return self.notify(e.to_string(), ToastKind::Error);
        }
        let keep_mode = self.agent.mode;
        self.agent = AgentUi {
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
        self.agent.demo = false;
        self.agent.ready = false;
        self.agent.running = false;
        self.agent.turn_started = None;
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
        self.agent.turn_started = Some(Instant::now());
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

    fn set_agent_mode(&mut self, mode: Mode) {
        self.agent.mode = mode;
        if self.agent.ready {
            self.agent_send(AgentCmd::SetMode { mode });
        }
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
        if self.project.is_none() {
            ui.add_space(24.0);
            hint(ui, "Open a project to start an Advanced session.");
            return;
        }
        // Keys for the whole page: Shift+Tab cycles the mode, Esc stops a turn.
        if ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Tab)) {
            let next = next_mode(self.agent.mode);
            self.set_agent_mode(next);
        }
        if self.agent.running
            && self.agent.pending.is_none()
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.agent_send(AgentCmd::Interrupt);
        }

        self.agent_header(ui);
        ui.add_space(10.0);
        if secrets::key_source() == KeySource::Missing && !self.agent.demo {
            self.agent_settings_card(ui);
            ui.add_space(14.0);
        }

        let w = ui.available_width();
        let side = if w > 1180.0 { 280.0 } else { 0.0 };
        let gap = if side > 0.0 { 28.0 } else { 0.0 };
        let main_w = (w - side - gap).min(TRANSCRIPT_MAX + 40.0);
        let left_pad = ((w - side - gap - main_w) / 2.0).max(0.0);
        ui.horizontal_top(|ui| {
            ui.add_space(left_pad);
            ui.vertical(|ui| {
                ui.set_width(main_w);
                self.transcript(ui);
                ui.add_space(8.0);
                if self.agent.pending.is_some() {
                    self.approval_box(ui);
                    ui.add_space(8.0);
                }
                self.composer(ui);
                if side == 0.0 {
                    ui.add_space(10.0);
                    ui.collapsing("Session and changes", |ui| self.session_panel(ui));
                }
            });
            if side > 0.0 {
                ui.add_space(gap);
                ui.vertical(|ui| {
                    ui.set_width(side);
                    self.session_panel(ui);
                });
            }
        });
    }

    /// One slim row: title, status, model, cost, start/stop.
    fn agent_header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Advanced")
                    .size(HEADING + 2.0)
                    .strong()
                    .color(pal().text),
            );
            ui.add_space(6.0);
            let (text, color) = if self.agent.running {
                ("working", pal().orange)
            } else if self.agent.ready {
                ("ready", pal().success)
            } else if self.agent.active() {
                ("starting", pal().warning)
            } else {
                ("no session", pal().text_muted)
            };
            badge(ui, text, color);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.agent.active() {
                    if ui.button("End session").clicked() {
                        self.stop_agent();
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
            });
        });
    }

    fn transcript(&mut self, ui: &mut Ui) {
        let reserve = if self.agent.pending.is_some() {
            330.0
        } else {
            150.0
        };
        let height = (ui.available_height() - reserve).max(240.0);
        ScrollArea::vertical()
            .id_salt("agent-transcript")
            .max_height(height)
            .min_scrolled_height(height)
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                if self.agent.entries.is_empty() {
                    ui.add_space(8.0);
                    hint(ui, "Start a session, then say what you need: \"the macOS export fails at the assets step\", \"port this to the web and fix what breaks\". Attach logs or screenshots by dropping them on the window.");
                }
                for e in &self.agent.entries {
                    entry(ui, e);
                    ui.add_space(10.0);
                }
                if !self.agent.streaming.is_empty() {
                    ui.horizontal_top(|ui| {
                        bullet(ui, pal().text, false);
                        ui.label(RichText::new(&self.agent.streaming).color(pal().text));
                    });
                }
                if self.agent.running && self.agent.pending.is_none() {
                    ui.horizontal(|ui| {
                        spinner_star(ui, pal().orange);
                        let secs = self
                            .agent
                            .turn_started
                            .map(|t| t.elapsed().as_secs())
                            .unwrap_or(0);
                        ui.label(RichText::new("Working…").color(pal().orange));
                        ui.label(
                            RichText::new(format!("({secs}s · esc to stop)"))
                                .size(BODY_SM)
                                .color(pal().text_faint),
                        );
                    });
                    ui.ctx().request_repaint_after(Duration::from_millis(500));
                }
            });
    }

    /// The approval as a box of numbered choices (↑/↓ or 1-3, Enter).
    fn approval_box(&mut self, ui: &mut Ui) {
        let feedback_id = egui::Id::new("agent-feedback");
        let typing = ui.memory(|m| m.has_focus(feedback_id));
        let Some(p) = self.agent.pending.as_mut() else {
            return;
        };
        let plan = p.plan;
        let options: Vec<String> = if plan {
            vec![
                "Yes, and let it work in auto".into(),
                "Yes, and approve each step (manual)".into(),
                "No, keep planning".into(),
            ]
        } else {
            let mut o = vec!["Yes".into()];
            if p.reason.is_empty() {
                o.push(format!(
                    "Yes, and don't ask again for {} this session",
                    tool_title(&p.tool)
                ));
            }
            o.push("No, and tell the agent what to do instead".into());
            o
        };
        let last = options.len() - 1;
        let mut confirm = false;
        if !typing {
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    p.choice = (p.choice + 1).min(last);
                }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    p.choice = p.choice.saturating_sub(1);
                }
                for (n, key) in [Key::Num1, Key::Num2, Key::Num3].into_iter().enumerate() {
                    if n <= last && i.consume_key(Modifiers::NONE, key) {
                        p.choice = n;
                        confirm = true;
                    }
                }
                if i.consume_key(Modifiers::NONE, Key::Enter) {
                    confirm = true;
                }
            });
        }
        let accent = if plan { pal().teal } else { pal().orange };
        Frame::new()
            .stroke(Stroke::new(1.0_f32, accent))
            .corner_radius(CornerRadius::same(RADIUS_SM))
            .inner_margin(Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let title = if plan {
                    "The plan is ready".to_owned()
                } else {
                    action_title(&p.tool).to_owned()
                };
                ui.label(RichText::new(title).strong().color(accent));
                if !plan {
                    ui.label(
                        RichText::new(format!("{}({})", tool_title(&p.tool), p.summary))
                            .monospace()
                            .size(12.5)
                            .color(pal().text),
                    );
                    if !p.preview.is_empty() && p.preview.trim() != p.summary.trim() {
                        ui.add_space(4.0);
                        code_block(ui, &p.preview, 200.0, "approval-preview");
                    }
                    if !p.reason.is_empty() {
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(format!("Asks you because it {}.", p.reason))
                                .size(BODY_SM)
                                .color(pal().warning),
                        );
                    }
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new(if plan { "Go ahead?" } else { "Allow this?" }).color(pal().text),
                );
                for (i, label) in options.iter().enumerate() {
                    let selected = p.choice == i;
                    let text = format!("{} {}. {label}", if selected { "›" } else { " " }, i + 1);
                    let r = ui.add(
                        egui::Label::new(
                            RichText::new(text)
                                .monospace()
                                .size(13.0)
                                .color(if selected { accent } else { pal().text_muted }),
                        )
                        .sense(Sense::click()),
                    );
                    if r.hovered() {
                        p.choice = i;
                    }
                    if r.clicked() {
                        p.choice = i;
                        confirm = true;
                    }
                }
                if p.choice == last {
                    ui.add_space(4.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut p.feedback)
                            .id(feedback_id)
                            .hint_text(if plan {
                                "What should change?"
                            } else {
                                "What should it do instead? (optional)"
                            })
                            .desired_width(f32::INFINITY),
                    );
                }
                ui.add_space(2.0);
                ui.label(
                    RichText::new("↑/↓ to choose · Enter to confirm")
                        .size(BODY_SM - 1.0)
                        .color(pal().text_faint),
                );
            });
        if typing && ui.input(|i| i.key_pressed(Key::Enter)) {
            confirm = true;
        }
        if confirm {
            let choice = p.choice;
            let (allow, always, mode) = if plan {
                match choice {
                    0 => (true, false, Some(Mode::Auto)),
                    1 => (true, false, Some(Mode::Manual)),
                    _ => (false, false, None),
                }
            } else if choice == last {
                (false, false, None)
            } else {
                (true, choice == 1, None)
            };
            self.answer(allow, always, mode);
        }
    }

    /// The input: a pill with `+` (attach) on the left and Send / Stop on
    /// the right; Enter sends, Shift+Enter adds a line. Under it: the mode
    /// on the left (click or Shift+Tab), the model and cost on the right.
    fn composer(&mut self, ui: &mut Ui) {
        let id = egui::Id::new("agent-composer");
        let enabled = self.agent.ready && !self.agent.running && self.agent.pending.is_none();
        let focused = ui.memory(|m| m.has_focus(id));
        let mut send =
            focused && enabled && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        let mut stop = false;
        let mut attach = false;
        Frame::new()
            .fill(pal().card)
            .stroke(Stroke::new(
                1.0_f32,
                if focused {
                    pal().border_strong
                } else {
                    pal().border
                },
            ))
            .corner_radius(CornerRadius::same(RADIUS_LG + 4))
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if !self.agent.attachments.is_empty() {
                    let mut remove = None;
                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(6.0);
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
                    ui.add_space(4.0);
                }
                ui.horizontal(|ui| {
                    if round_button(ui, self.agent.ready, RoundIcon::Plus, false)
                        .on_hover_text(
                            "Attach logs, screenshots or tools (or drop files on the window)",
                        )
                        .clicked()
                    {
                        attach = true;
                    }
                    let hint_text = if !self.agent.active() {
                        "Start a session to talk to the agent"
                    } else if !self.agent.ready {
                        "Copying the game…"
                    } else if self.agent.running {
                        "The agent is working · esc to stop"
                    } else {
                        "Describe the problem or what to do · Enter to send"
                    };
                    let right = 44.0;
                    ui.add_enabled(
                        self.agent.ready,
                        egui::TextEdit::multiline(&mut self.agent.input)
                            .id(id)
                            .frame(false)
                            .hint_text(hint_text)
                            .desired_rows(1)
                            .desired_width(ui.available_width() - right),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.agent.running {
                            if round_button(ui, true, RoundIcon::Stop, true)
                                .on_hover_text("Stop the turn (esc)")
                                .clicked()
                            {
                                stop = true;
                            }
                        } else if round_button(
                            ui,
                            enabled && !self.agent.input.trim().is_empty(),
                            RoundIcon::Send,
                            true,
                        )
                        .on_hover_text("Send (Enter)")
                        .clicked()
                        {
                            send = true;
                        }
                    });
                });
            });
        if attach && let Some(files) = rfd::FileDialog::new().pick_files() {
            self.attach_dropped(&files);
        }
        if stop {
            self.agent_send(AgentCmd::Interrupt);
        }
        if send && enabled {
            self.send_message();
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(14.0);
            let m = self.agent.mode;
            let r = ui
                .add(
                    egui::Label::new(
                        RichText::new(format!("»  {}", m.label()))
                            .size(BODY_SM + 0.5)
                            .color(mode_color(m)),
                    )
                    .sense(Sense::click()),
                )
                .on_hover_text(format!(
                    "{}\n\n{}  (click or shift+tab to switch)",
                    mode_line(m),
                    m.help()
                ));
            if r.clicked() {
                self.set_agent_mode(next_mode(m));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(14.0);
                if self.agent.cost > 0.0 {
                    ui.label(
                        RichText::new(format!("${:.2}", self.agent.cost))
                            .size(BODY_SM + 0.5)
                            .color(pal().text_muted),
                    );
                }
                let mut model = if self.agent.model.is_empty() {
                    self.app_settings.agent_model()
                } else {
                    self.agent.model.clone()
                };
                let label = model_label(&model).replace("Claude ", "");
                egui::ComboBox::from_id_salt("agent-model")
                    .selected_text(RichText::new(label).size(BODY_SM + 0.5).color(pal().text))
                    .width(0.0)
                    .show_ui(ui, |ui| {
                        for (mid, l) in MODELS {
                            ui.selectable_value(&mut model, (*mid).to_owned(), *l);
                        }
                    });
                if model != self.agent.model {
                    self.agent.model = model.clone();
                    if self.agent.ready {
                        self.agent_send(AgentCmd::SetModel { model });
                    }
                }
            });
        });
    }

    /// Session folder, actions, changed files and skills.
    fn session_panel(&mut self, ui: &mut Ui) {
        let section = |ui: &mut Ui, title: &str| {
            ui.add_space(6.0);
            ui.label(
                RichText::new(title.to_uppercase())
                    .size(BODY_SM - 1.0)
                    .strong()
                    .color(pal().text_faint),
            );
            ui.add_space(2.0);
        };
        section(ui, "Session");
        match &self.agent.session {
            Some(root) => {
                ui.label(
                    RichText::new(widgets::display_path(root))
                        .monospace()
                        .size(BODY_SM - 1.0)
                        .color(pal().text_muted),
                );
                if ui.small_button("Show in Finder").clicked() {
                    let _ = open_folder(root);
                }
            }
            None => hint(
                ui,
                "The game is copied into the project's .ptk/agent folder when a session starts.",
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
        ui.add_space(4.0);
        let idle = self.agent.ready && !self.agent.running;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    idle && self.agent.git,
                    egui::Button::new("Undo turn").small(),
                )
                .clicked()
            {
                self.agent_send(AgentCmd::UndoTurn);
            }
            if ui
                .add_enabled(
                    idle && self.agent.git,
                    egui::Button::new("Save as patch").small(),
                )
                .on_hover_text("Text changes only, into the project's patches/ folder")
                .clicked()
            {
                self.agent_send(AgentCmd::SavePatch { name: None });
            }
        });

        section(ui, "Changes");
        if self.agent.changes.is_empty() {
            hint(ui, "No changes yet.");
        }
        for f in self.agent.changes.iter().take(40) {
            ui.horizontal(|ui| {
                if f.binary {
                    ui.label(
                        RichText::new("bin")
                            .monospace()
                            .size(BODY_SM - 1.0)
                            .color(pal().text_muted),
                    );
                } else {
                    ui.label(
                        RichText::new(format!("+{}", f.added))
                            .monospace()
                            .size(BODY_SM - 1.0)
                            .color(pal().success),
                    );
                    ui.label(
                        RichText::new(format!("-{}", f.removed))
                            .monospace()
                            .size(BODY_SM - 1.0)
                            .color(pal().danger),
                    );
                }
                ui.label(RichText::new(&f.path).monospace().size(BODY_SM - 1.0));
            });
        }
        if self.agent.ready && ui.small_button("Refresh").clicked() {
            self.agent_send(AgentCmd::Changes);
        }
        if !self.agent.diff.is_empty() {
            ui.collapsing("Last turn's diff", |ui| {
                code_block(ui, &self.agent.diff, 260.0, "agent-diff");
            });
        }

        section(ui, "Skills");
        if !self.agent.skills.is_empty() {
            ui.label(
                RichText::new(self.agent.skills.join(" · "))
                    .size(BODY_SM - 1.0)
                    .color(pal().text_muted),
            );
        }
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.agent.skill_name)
                    .hint_text("save what worked as…")
                    .desired_width(170.0),
            );
            if ui
                .add_enabled(
                    idle && !self.agent.skill_name.trim().is_empty(),
                    egui::Button::new("Save").small(),
                )
                .clicked()
            {
                let name = std::mem::take(&mut self.agent.skill_name);
                self.agent.running = true;
                self.agent.turn_started = Some(Instant::now());
                self.agent_send(AgentCmd::SaveSkill {
                    name,
                    description: String::new(),
                });
            }
        });
    }

    /// API key, model and budget (on Settings → Advanced, and on the page
    /// until a key is set).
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
}

#[derive(Clone, Copy)]
enum RoundIcon {
    Plus,
    Send,
    Stop,
}

/// A 30 px round icon button; `filled` is the strong (primary) style.
fn round_button(ui: &mut Ui, enabled: bool, icon: RoundIcon, filled: bool) -> egui::Response {
    let size = 30.0;
    let (rect, r) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let r = if enabled {
        r
    } else {
        ui.interact(rect, r.id, Sense::hover())
    };
    let c = rect.center();
    let (bg, fg) = if !enabled {
        (
            if filled {
                pal().disabled_bg
            } else {
                Color32::TRANSPARENT
            },
            pal().disabled_text,
        )
    } else if filled {
        (
            if r.hovered() {
                pal().primary_hover
            } else {
                pal().primary
            },
            pal().on_primary,
        )
    } else {
        (
            if r.hovered() {
                pal().hover
            } else {
                Color32::TRANSPARENT
            },
            pal().text,
        )
    };
    let p = ui.painter();
    p.circle_filled(c, size / 2.0, bg);
    let s = Stroke::new(1.8_f32, fg);
    match icon {
        RoundIcon::Plus => {
            p.line_segment([c - vec2(6.5, 0.0), c + vec2(6.5, 0.0)], s);
            p.line_segment([c - vec2(0.0, 6.5), c + vec2(0.0, 6.5)], s);
        }
        RoundIcon::Send => {
            p.line_segment([c + vec2(0.0, 6.0), c - vec2(0.0, 6.0)], s);
            p.line_segment([c - vec2(0.0, 6.0), c + vec2(-5.0, -1.0)], s);
            p.line_segment([c - vec2(0.0, 6.0), c + vec2(5.0, -1.0)], s);
        }
        RoundIcon::Stop => {
            p.rect_filled(
                egui::Rect::from_center_size(c, vec2(10.0, 10.0)),
                CornerRadius::same(2),
                fg,
            );
        }
    }
    if r.has_focus() {
        widgets::focus_ring(ui, rect, CornerRadius::same((size / 2.0) as u8));
    }
    r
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
            Frame::new()
                .fill(pal().control)
                .corner_radius(CornerRadius::same(RADIUS_SM))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_top(|ui| {
                        ui.label(RichText::new("›").color(pal().text_muted));
                        ui.vertical(|ui| {
                            ui.label(RichText::new(text).color(pal().text));
                            if !attachments.is_empty() {
                                ui.label(
                                    RichText::new(format!("📎 {}", attachments.join(", ")))
                                        .size(BODY_SM)
                                        .color(pal().text_muted),
                                );
                            }
                        });
                    });
                });
        }
        Entry::Assistant(text) => {
            ui.horizontal_top(|ui| {
                bullet(ui, pal().text, false);
                ui.label(RichText::new(text).color(pal().text));
            });
        }
        Entry::Tool {
            name,
            summary,
            result,
            error,
            ..
        } => {
            let color = match (result, error) {
                (_, true) => pal().danger,
                (Some(_), false) => pal().success,
                (None, _) => pal().text_muted,
            };
            ui.horizontal_top(|ui| {
                bullet(ui, color, result.is_none());
                ui.label(RichText::new(tool_title(name)).strong().color(pal().text));
                ui.label(
                    RichText::new(format!("({summary})"))
                        .monospace()
                        .size(12.5)
                        .color(pal().text_muted),
                );
            });
            let body = result.clone().unwrap_or_else(|| "Running…".into());
            ui.horizontal_top(|ui| {
                elbow(ui);
                ui.label(RichText::new(body).monospace().size(12.0).color(if *error {
                    pal().danger
                } else {
                    pal().text_muted
                }));
            });
        }
        Entry::Notice { text, kind } => {
            let color = match kind {
                ToastKind::Ok => pal().success,
                ToastKind::Error => pal().danger,
                ToastKind::Info => pal().text_faint,
            };
            ui.horizontal_top(|ui| {
                ui.add_space(GUTTER);
                ui.label(RichText::new(text).size(BODY_SM).color(color));
            });
        }
        Entry::Plan(markdown) => {
            ui.horizontal_top(|ui| {
                bullet(ui, pal().teal, false);
                Frame::new()
                    .stroke(Stroke::new(1.0_f32, pal().border_strong))
                    .corner_radius(CornerRadius::same(RADIUS_SM))
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Plan").strong().color(pal().teal));
                            ui.add_space(2.0);
                            ui.label(RichText::new(markdown).color(pal().text));
                        });
                    });
            });
        }
    }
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
            matches!(&ui.entries[1], Entry::Tool { error: true, result: Some(r), .. } if r.starts_with("boom"))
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

    #[test]
    fn helpers() {
        assert_eq!(result_lines("a\n\nb\nc\nd", 2), "a\nb\n… +2 lines");
        assert_eq!(result_lines("", 2), "Done");
        assert_eq!(next_mode(Mode::Manual), Mode::Auto);
        assert_eq!(next_mode(Mode::Plan), Mode::Manual);
        assert_eq!(tool_title("mcp__ptk__export"), "ptk export");
        assert_eq!(action_title("Bash"), "Run command");
        for kind in ["chat", "approval", "plan"] {
            assert!(!AgentUi::demo(kind).entries.is_empty());
        }
    }
}
