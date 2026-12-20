//! The conversation loop: send, stream, run tools (with approval), repeat.
//!
//! One thread per conversation. The history is append only, which keeps the
//! prompt cache and the model's thinking blocks valid; the only edit is
//! dropping a whole turn that was refused.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use anthropic::types::beta::messages::{
    BetaCacheControl, BetaCompact20260112Edit, BetaContentBlock, BetaContentBlockDelta,
    BetaContextManagementConfig, BetaEffortLevel, BetaFallbacksParam, BetaMessage,
    BetaMessageParam, BetaMessageStreamEvent, BetaOutputConfig, BetaStopReason,
    BetaThinkingConfigAdaptive, BetaThinkingDisplayMode, BetaTool, BetaToolInputSchema,
    MessageCreateParams,
};
use anthropic::{ApiErrorKind, CallError, Client, StreamError};
use tokio::sync::{Notify, mpsc};

use crate::tools::{self, Call, Risk, Workspace};

/// Models offered in the app; the first is the default.
pub const MODELS: [(&str, &str); 4] = [
    ("claude-opus-5-5", "Opus 5.5"),
    ("claude-sonnet-5-5", "Sonnet 5.5"),
    ("claude-haiku-5-5", "Haiku 5.5"),
    ("claude-fable-5-2", "Fable 5.2"),
];
pub const EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];
pub const DEFAULT_EFFORT: &str = "high";

/// Requests one user message may lead to. Far above any real task; it
/// stops a loop that goes nowhere from spending money unattended.
const MAX_STEPS: usize = 150;
const MAX_TOKENS: i64 = 64_000;

/// What runs without asking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Looks and explains; changes nothing.
    ReadOnly,
    /// Asks before every change, build and command.
    #[default]
    Ask,
    /// File edits in the project run; builds and commands still ask.
    AutoEdits,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// More text of the reply.
    Text(String),
    /// More of a progress note between tool calls.
    Note(String),
    /// The block being written is complete.
    BlockEnd,
    ToolStart {
        id: String,
        action: String,
        subject: String,
        detail: String,
    },
    /// The tool waits for [`Agent::decide`].
    Approval {
        id: String,
        risk: Risk,
        reason: String,
    },
    ToolProgress {
        id: String,
        text: String,
    },
    ToolEnd {
        id: String,
        ok: bool,
        output: String,
    },
    /// A file of the project changed (relative path).
    Changed(String),
    /// Tokens of one request.
    Usage {
        input: i64,
        cached: i64,
        output: i64,
    },
    /// The turn is over.
    Done(End),
}

#[derive(Clone, Debug, PartialEq)]
pub enum End {
    Finished,
    Stopped,
    Failed(String),
}

#[derive(Default)]
struct Stop {
    flag: AtomicBool,
    notify: Notify,
}

impl Stop {
    async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            if self.flag.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }
}

/// A running conversation. Dropping it ends the conversation.
pub struct Agent {
    messages: mpsc::UnboundedSender<String>,
    decisions: mpsc::UnboundedSender<(String, bool)>,
    stop: Arc<Stop>,
    mode: Arc<AtomicU8>,
}

impl Agent {
    /// Starts a conversation; `emit` is called from its thread.
    pub fn start(
        client: Client,
        workspace: Workspace,
        model: &str,
        effort: &str,
        emit: impl Fn(Event) + Send + Sync + 'static,
    ) -> Agent {
        let (messages, message_rx) = mpsc::unbounded_channel();
        let (decisions, decision_rx) = mpsc::unbounded_channel();
        let stop = Arc::new(Stop::default());
        let mode = Arc::new(AtomicU8::new(Mode::Ask as u8));
        let worker = Worker {
            client,
            workspace: Arc::new(workspace),
            params: base_params(model, effort),
            decisions: decision_rx,
            stop: stop.clone(),
            mode: mode.clone(),
            emit: Arc::new(emit),
        };
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            match rt {
                Ok(rt) => rt.block_on(worker.serve(message_rx)),
                Err(e) => (worker.emit)(Event::Done(End::Failed(e.to_string()))),
            }
        });
        Agent {
            messages,
            decisions,
            stop,
            mode,
        }
    }

    pub fn send(&self, text: String) {
        self.stop.flag.store(false, Ordering::SeqCst);
        let _ = self.messages.send(text);
    }

    pub fn stop(&self) {
        self.stop.flag.store(true, Ordering::SeqCst);
        self.stop.notify.notify_waiters();
    }

    pub fn decide(&self, id: &str, allow: bool) {
        let _ = self.decisions.send((id.to_owned(), allow));
    }

    /// Applies from the next tool call on.
    pub fn set_mode(&self, mode: Mode) {
        self.mode.store(mode as u8, Ordering::SeqCst);
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.stop();
    }
}

fn base_params(model: &str, effort: &str) -> MessageCreateParams {
    let haiku = model.contains("haiku");
    // Progress notes between tool calls; Haiku only has summaries.
    let display = if haiku {
        BetaThinkingDisplayMode::Summarized
    } else {
        BetaThinkingDisplayMode::Updates
    };
    let mut p = MessageCreateParams::new(model, Vec::<BetaMessageParam>::new(), MAX_TOKENS)
        .system(include_str!("prompt.md"))
        .cache_control(BetaCacheControl::ephemeral())
        .thinking(BetaThinkingConfigAdaptive::new().display(display))
        .output_config(BetaOutputConfig::new().effort(effort_level(effort)))
        .add_beta("compact-2026-01-12")
        .context_management(
            BetaContextManagementConfig::new().add_edit(BetaCompact20260112Edit::new()),
        );
    if !haiku {
        // A safety classifier can decline reverse engineering that is fine;
        // the API then retries on another model by itself.
        p = p
            .add_beta("thinking-display-updates-2026-08-18")
            .add_beta("server-side-fallback-2026-07-01")
            .fallbacks(BetaFallbacksParam::Default);
    }
    for (name, description, schema) in tools::definitions() {
        let schema = BetaToolInputSchema::try_from(schema).expect("tool schemas are objects");
        p = p.add_tool(
            BetaTool::new(name, schema)
                .description(description.to_owned())
                .eager_input_streaming(true),
        );
    }
    p
}

fn effort_level(effort: &str) -> BetaEffortLevel {
    match effort {
        "low" => BetaEffortLevel::Low,
        "medium" => BetaEffortLevel::Medium,
        "xhigh" => BetaEffortLevel::XHigh,
        _ => BetaEffortLevel::High,
    }
}

struct Worker {
    client: Client,
    workspace: Arc<Workspace>,
    params: MessageCreateParams,
    decisions: mpsc::UnboundedReceiver<(String, bool)>,
    stop: Arc<Stop>,
    mode: Arc<AtomicU8>,
    emit: Arc<dyn Fn(Event) + Send + Sync>,
}

impl Worker {
    async fn serve(mut self, mut messages: mpsc::UnboundedReceiver<String>) {
        while let Some(text) = messages.recv().await {
            let end = self.turn(text).await;
            (self.emit)(Event::Done(end));
        }
    }

    fn stopped(&self) -> bool {
        self.stop.flag.load(Ordering::SeqCst)
    }

    async fn turn(&mut self, text: String) -> End {
        let before = self.params.clone();
        self.add(BetaMessageParam::user(text));
        for _ in 0..MAX_STEPS {
            let stop = self.stop.clone();
            let reply = tokio::select! {
                _ = stop.wait() => return End::Stopped,
                r = self.request() => match r {
                    Ok(r) => r,
                    Err(e) => return End::Failed(e),
                },
            };
            let mut reply = reply;
            (self.emit)(Event::Usage {
                input: reply.usage.input_tokens
                    + reply.usage.cache_creation_input_tokens.unwrap_or(0),
                cached: reply.usage.cache_read_input_tokens.unwrap_or(0),
                output: reply.usage.output_tokens,
            });
            clean(&mut reply);
            match &reply.stop_reason {
                Some(BetaStopReason::ToolUse) => {
                    let mut results = Vec::new();
                    for block in reply.tool_uses() {
                        // Every call needs a result, also after a stop.
                        results.push(
                            match self.tool(&block.id, &block.name, &block.input).await {
                                Ok(text) => block.result(text),
                                Err(text) => block.error_result(text),
                            },
                        );
                    }
                    self.add(reply);
                    self.add(BetaMessageParam::user(results));
                    if self.stopped() {
                        return End::Stopped;
                    }
                }
                Some(BetaStopReason::PauseTurn | BetaStopReason::Compaction) => self.add(reply),
                Some(BetaStopReason::EndTurn | BetaStopReason::StopSequence) => {
                    if !reply.content.is_empty() {
                        self.add(reply);
                    }
                    return End::Finished;
                }
                Some(BetaStopReason::Refusal) => {
                    self.params = before;
                    return End::Failed(
                        "Claude declined this request, so the message was left out of the conversation. Rephrase it, or ask for another part of the task."
                            .into(),
                    );
                }
                Some(BetaStopReason::MaxTokens) => {
                    // A tool call at the end may be cut in half.
                    reply
                        .content
                        .retain(|b| !matches!(b, BetaContentBlock::ToolUse(_)));
                    if !reply.content.is_empty() {
                        self.add(reply);
                    }
                    return End::Failed(
                        "The reply was too long and was cut off. Write \"continue\" to go on."
                            .into(),
                    );
                }
                Some(BetaStopReason::ModelContextWindowExceeded) => {
                    return End::Failed("This conversation is full. Start a new one.".into());
                }
                other => return End::Failed(format!("The reply ended unexpectedly ({other:?}).")),
            }
        }
        End::Failed(format!(
            "Paused after {MAX_STEPS} steps. Write \"continue\" to go on."
        ))
    }

    fn add(&mut self, message: impl Into<BetaMessageParam>) {
        self.params = self.params.clone().add_message(message);
    }

    /// One streamed request; text and notes are emitted as they arrive.
    async fn request(&self) -> Result<BetaMessage, String> {
        let mut stream = self
            .client
            .beta()
            .messages()
            .create_stream(&self.params)
            .accumulate()
            .await
            .map_err(|e| explain(&e))?;
        while let Some(event) = stream.try_next().await.map_err(|e| interrupted(&e))? {
            match &event {
                BetaMessageStreamEvent::ContentBlockDelta(d) => match &d.delta {
                    BetaContentBlockDelta::Text(t) => (self.emit)(Event::Text(t.text.clone())),
                    BetaContentBlockDelta::Thinking(t) if !t.thinking.is_empty() => {
                        (self.emit)(Event::Note(t.thinking.clone()))
                    }
                    _ => {}
                },
                BetaMessageStreamEvent::ContentBlockStop(_) => (self.emit)(Event::BlockEnd),
                _ => {}
            }
        }
        stream.final_message().await.map_err(|e| interrupted(&e))
    }

    async fn tool(
        &mut self,
        id: &str,
        name: &str,
        input: &serde_json::Value,
    ) -> Result<String, String> {
        let call = match Call::parse(name, input) {
            Ok(c) => c,
            Err(e) => {
                self.start(id, name.to_owned(), String::new(), String::new());
                return self.end(id, Err(e));
            }
        };
        let (action, subject) = call.title();
        self.start(id, action.to_owned(), subject, call.detail());
        if self.stopped() {
            return self.end(id, Err("The user stopped the work.".into()));
        }
        if let Err(why) = self.approve(id, &call).await {
            return self.end(id, Err(why));
        }
        let (ws, stop, emit) = (self.workspace.clone(), self.stop.clone(), self.emit.clone());
        let tool_id = id.to_owned();
        let result = tokio::task::spawn_blocking(move || {
            ws.run(&call, &stop.flag, &mut |text| {
                emit(Event::ToolProgress {
                    id: tool_id.clone(),
                    text: text.to_owned(),
                })
            })
        })
        .await
        .unwrap_or_else(|e| Err(format!("the tool crashed: {e}")));
        match result {
            Ok(out) => {
                if let Some(path) = out.changed {
                    (self.emit)(Event::Changed(path));
                }
                self.end(id, Ok(out.text))
            }
            Err(e) => self.end(id, Err(e)),
        }
    }

    /// Err: what the model is told instead of a result.
    async fn approve(&mut self, id: &str, call: &Call) -> Result<(), String> {
        let mode = self.mode.load(Ordering::SeqCst);
        let risk = call.risk();
        if risk == Risk::Read || (risk == Risk::Edit && mode == Mode::AutoEdits as u8) {
            return Ok(());
        }
        if mode == Mode::ReadOnly as u8 {
            return Err("The app is in read-only mode: describe the change instead of making it. The user can switch the mode below the message box.".into());
        }
        (self.emit)(Event::Approval {
            id: id.to_owned(),
            risk,
            reason: call.reason().to_owned(),
        });
        let stop = self.stop.clone();
        loop {
            tokio::select! {
                _ = stop.wait() => return Err("The user stopped the work.".into()),
                d = self.decisions.recv() => match d {
                    Some((i, true)) if i == id => return Ok(()),
                    Some((i, false)) if i == id => return Err("The user declined this action.".into()),
                    Some(_) => {} // a late click on an older card
                    None => return Err("The conversation was closed.".into()),
                },
            }
        }
    }

    fn start(&self, id: &str, action: String, subject: String, detail: String) {
        (self.emit)(Event::ToolStart {
            id: id.to_owned(),
            action,
            subject,
            detail,
        });
    }

    fn end(&self, id: &str, result: Result<String, String>) -> Result<String, String> {
        let (ok, output) = match &result {
            Ok(t) => (true, t.clone()),
            Err(t) => (false, t.clone()),
        };
        (self.emit)(Event::ToolEnd {
            id: id.to_owned(),
            ok,
            output,
        });
        result
    }
}

/// Makes a reply fit to send back: no empty text, and, when a fallback
/// model took over, none of the first model's thinking or tool calls.
fn clean(reply: &mut BetaMessage) {
    let last = reply.content.iter().rposition(|b| b.kind() == "fallback");
    let mut i = 0;
    reply.content.retain(|b| {
        let dropped = last.is_some_and(|l| i < l)
            && !matches!(b, BetaContentBlock::Text(_))
            && b.kind() != "fallback";
        i += 1;
        !dropped && !matches!(b, BetaContentBlock::Text(t) if t.text.is_empty())
    });
}

fn explain(e: &CallError) -> String {
    match e {
        CallError::Api(a) => match a.kind() {
            ApiErrorKind::Authentication => {
                "The API did not accept the key or sign-in. Check it under Connection.".into()
            }
            ApiErrorKind::RateLimit => {
                format!("Too many requests right now. Try again in a minute. ({a})")
            }
            _ => format!("The Claude API returned an error: {a}"),
        },
        CallError::Timeout(_) => "The Claude API did not answer in time. Try again.".into(),
        CallError::Connection(_) => {
            "Could not reach the Claude API. Check the internet connection.".into()
        }
        other => other.to_string(),
    }
}

fn interrupted(e: &StreamError) -> String {
    format!("The reply was interrupted: {e}. Send the message again, or write \"continue\".")
}
