//! Client for the Advanced agent (`engine/ptk_agent`).
//!
//! The agent is a separate Python process (`python -m ptk_agent`) that runs a
//! Claude agent through the Claude Agent SDK. Unlike the engine's JSON-RPC,
//! the line protocol goes both ways at any time: the agent streams
//! [`AgentEvent`]s while a turn runs and asks for approvals; ptk sends
//! [`AgentCmd`]s. See `engine/ptk_agent/protocol.py` for the full list.
//!
//! The agent works on a copy of the game in a session folder
//! (`<project>/.ptk/agent/<id>/`) and never writes the original.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::engine::{self, EngineError};

/// Version of the agent line protocol.
pub const PROTOCOL_VERSION: u32 = 1;

/// The model the agent uses unless the owner picks another.
pub const DEFAULT_MODEL: &str = "claude-opus-5-5";

/// Models offered in the GUI (any model id is accepted).
pub const MODELS: &[(&str, &str)] = &[
    ("claude-opus-5-5", "Claude Opus 5.5"),
    ("claude-sonnet-5-5", "Claude Sonnet 5.5"),
    ("claude-fable-5-2", "Claude Fable 5.2"),
    ("claude-haiku-5-5", "Claude Haiku 5.5"),
];

/// How much the agent may do without asking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Edits and commands inside the session folder run without asking.
    Auto,
    /// Every edit and command waits for the owner.
    #[default]
    Manual,
    /// Read and diagnose only, then propose a plan.
    Plan,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Auto, Mode::Manual, Mode::Plan];

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Auto => "auto",
            Mode::Manual => "manual",
            Mode::Plan => "plan",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::Auto => "Auto",
            Mode::Manual => "Manual",
            Mode::Plan => "Plan",
        }
    }

    pub fn help(self) -> &'static str {
        match self {
            Mode::Auto => {
                "Edits and runs commands in the game copy without asking. Network, installs and \
                 anything outside the session still ask."
            }
            Mode::Manual => "Every edit and command waits for your approval, with a preview.",
            Mode::Plan => {
                "Reads and diagnoses only, then proposes a plan you approve into Auto or Manual."
            }
        }
    }

    pub fn parse(s: &str) -> Option<Mode> {
        Mode::ALL
            .into_iter()
            .find(|m| m.as_str().eq_ignore_ascii_case(s.trim()))
    }
}

/// A command to the agent.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum AgentCmd {
    Start {
        game: PathBuf,
        #[serde(skip_serializing_if = "Option::is_none")]
        project: Option<PathBuf>,
        /// Reopen an earlier session folder instead of copying the game.
        #[serde(skip_serializing_if = "Option::is_none")]
        session: Option<PathBuf>,
        mode: Mode,
        model: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        budget_usd: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        content_license: Option<String>,
        /// The rights holder's permission recorded in the project.
        #[serde(skip_serializing_if = "Option::is_none")]
        porting_permission: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        engine: Option<String>,
    },
    Message {
        text: String,
        attachments: Vec<PathBuf>,
    },
    Permission {
        id: String,
        allow: bool,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        always: bool,
        /// For a plan: the mode to continue in.
        #[serde(skip_serializing_if = "Option::is_none")]
        mode: Option<Mode>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        interrupt: bool,
    },
    SetMode {
        mode: Mode,
    },
    SetModel {
        model: String,
    },
    Interrupt,
    UndoTurn,
    SavePatch {
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    SaveSkill {
        name: String,
        description: String,
    },
    Changes,
    Stop,
}

/// A file that differs from the original copy.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    #[serde(default)]
    pub binary: bool,
    #[serde(default)]
    pub added: u64,
    #[serde(default)]
    pub removed: u64,
}

/// Something the agent reports.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AgentEvent {
    Hello {
        protocol: u32,
    },
    Ready {
        session: String,
        root: PathBuf,
        game: PathBuf,
        mode: Mode,
        model: String,
        #[serde(default)]
        skills: Vec<String>,
        #[serde(default)]
        untracked_big: u64,
        #[serde(default)]
        git: bool,
    },
    Refused {
        reason: String,
    },
    TextDelta {
        text: String,
    },
    Text {
        text: String,
    },
    Thinking {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        #[serde(default)]
        summary: String,
    },
    ToolResult {
        id: String,
        #[serde(default)]
        is_error: bool,
        #[serde(default)]
        preview: String,
    },
    PermissionRequest {
        id: String,
        tool: String,
        #[serde(default)]
        summary: String,
        #[serde(default)]
        preview: String,
        #[serde(default)]
        reason: String,
    },
    Plan {
        id: String,
        markdown: String,
    },
    TurnDone {
        #[serde(default)]
        cost_usd: Option<f64>,
        #[serde(default)]
        turns: u64,
        #[serde(default)]
        is_error: bool,
        #[serde(default)]
        subtype: String,
        #[serde(default)]
        changed: bool,
    },
    Mode {
        mode: Mode,
    },
    Undone {
        what: String,
    },
    PatchSaved {
        path: PathBuf,
        #[serde(default)]
        files: Vec<String>,
        #[serde(default)]
        binary_skipped: Vec<String>,
    },
    SkillSaved {
        path: PathBuf,
    },
    Changes {
        #[serde(default)]
        files: Vec<ChangedFile>,
        #[serde(default)]
        diff: String,
    },
    Attached {
        path: String,
        #[serde(default)]
        size: u64,
        #[serde(default)]
        image: Option<String>,
    },
    Error {
        message: String,
        #[serde(default)]
        fatal: bool,
    },
    Stopped,
    /// An event from a newer agent this version does not know.
    #[serde(other)]
    Unknown,
}

impl AgentEvent {
    /// Parses one protocol line; a line that is not an event becomes an error.
    pub fn parse(line: &str) -> AgentEvent {
        serde_json::from_str(line).unwrap_or_else(|e| AgentEvent::Error {
            message: format!("unreadable agent output ({e}): {}", line.trim()),
            fatal: false,
        })
    }
}

/// How to start the agent.
#[derive(Clone, Debug)]
pub struct AgentCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, OsString)>,
}

impl AgentCommand {
    /// `python -m ptk_agent` with the engine's interpreter and source path,
    /// the `ptk` CLI the agent's tools call, and the stored API key.
    pub fn locate() -> Result<Self, EngineError> {
        let engine = engine::locate()?;
        let mut env = engine.env;
        if let Some(cli) = ptk_cli() {
            env.push(("PTK_CLI".into(), cli.into_os_string()));
        }
        if std::env::var_os("ANTHROPIC_API_KEY").is_none()
            && let Some(key) = crate::secrets::stored_api_key()
        {
            env.push(("ANTHROPIC_API_KEY".into(), key.into()));
        }
        Ok(AgentCommand {
            program: engine.program,
            args: vec!["-m".into(), "ptk_agent".into()],
            env,
        })
    }
}

/// The `ptk` CLI next to this executable, or on `PATH`.
pub fn ptk_cli() -> Option<PathBuf> {
    let name = if cfg!(windows) { "ptk.exe" } else { "ptk" };
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join(name)))
        .filter(|p| p.is_file())
        .or_else(|| engine::which("ptk"))
}

/// A running agent. Events arrive on the callback, from a reader thread.
pub struct AgentClient {
    child: Child,
    stdin: Option<ChildStdin>,
}

impl AgentClient {
    pub fn spawn(
        command: &AgentCommand,
        mut on_event: impl FnMut(AgentEvent) + Send + 'static,
    ) -> Result<Self, EngineError> {
        let mut cmd = Command::new(&command.program);
        cmd.args(&command.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        for (k, v) in &command.env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().map_err(|source| EngineError::Spawn {
            program: command.program.display().to_string(),
            source,
        })?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stdin = child.stdin.take();
        std::thread::Builder::new()
            .name("ptk-agent-events".into())
            .spawn(move || {
                let mut stopped = false;
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if line.trim().is_empty() {
                        continue;
                    }
                    let event = AgentEvent::parse(&line);
                    stopped |= event == AgentEvent::Stopped;
                    on_event(event);
                }
                if !stopped {
                    on_event(AgentEvent::Error {
                        message: "the agent process ended".into(),
                        fatal: true,
                    });
                    on_event(AgentEvent::Stopped);
                }
            })
            .map_err(EngineError::Io)?;
        Ok(AgentClient { child, stdin })
    }

    /// Locates and starts the agent.
    pub fn start(on_event: impl FnMut(AgentEvent) + Send + 'static) -> Result<Self, EngineError> {
        Self::spawn(&AgentCommand::locate()?, on_event)
    }

    pub fn send(&mut self, cmd: &AgentCmd) -> Result<(), EngineError> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| EngineError::Exited("the agent's input is closed".into()))?;
        let mut line = serde_json::to_string(cmd).expect("commands serialize");
        line.push('\n');
        stdin.write_all(line.as_bytes())?;
        stdin.flush()?;
        Ok(())
    }

    /// Asks the agent to stop, then waits up to `grace` before killing it.
    pub fn stop(&mut self, grace: Duration) {
        let _ = self.send(&AgentCmd::Stop);
        self.stdin = None;
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for AgentClient {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            self.stop(Duration::from_secs(2));
        }
    }
}

/// Earlier sessions of a project, newest first.
pub fn sessions(project: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(project.join(".ptk").join("agent"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("session.json").is_file())
        .collect();
    out.sort();
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::mpsc::channel;

    #[test]
    fn commands_serialize_like_the_python_side() {
        let c = AgentCmd::Start {
            game: "/g".into(),
            project: None,
            session: None,
            mode: Mode::Plan,
            model: DEFAULT_MODEL.into(),
            budget_usd: Some(2.5),
            content_license: None,
            porting_permission: None,
            engine: Some("godot".into()),
        };
        assert_eq!(
            serde_json::to_value(&c).unwrap(),
            json!({"cmd": "start", "game": "/g", "mode": "plan", "model": "claude-opus-5-5",
                   "budget_usd": 2.5, "engine": "godot"})
        );
        assert_eq!(
            serde_json::to_value(AgentCmd::Interrupt).unwrap(),
            json!({"cmd": "interrupt"})
        );
        let p = AgentCmd::Permission {
            id: "3".into(),
            allow: true,
            always: false,
            mode: Some(Mode::Auto),
            reason: None,
            interrupt: false,
        };
        assert_eq!(
            serde_json::to_value(p).unwrap(),
            json!({"cmd": "permission", "id": "3", "allow": true, "mode": "auto"})
        );
    }

    #[test]
    fn events_parse_and_unknown_ones_survive() {
        assert_eq!(
            AgentEvent::parse(r#"{"event":"text_delta","text":"hi"}"#),
            AgentEvent::TextDelta { text: "hi".into() }
        );
        assert_eq!(
            AgentEvent::parse(r#"{"event":"from_the_future","x":1}"#),
            AgentEvent::Unknown
        );
        assert!(matches!(
            AgentEvent::parse("not json"),
            AgentEvent::Error { fatal: false, .. }
        ));
        let e = AgentEvent::parse(
            r#"{"event":"turn_done","cost_usd":0.12,"turns":3,"is_error":false,"subtype":"success","changed":true}"#,
        );
        assert!(matches!(e, AgentEvent::TurnDone { changed: true, .. }));
        assert_eq!(Mode::parse(" AUTO "), Some(Mode::Auto));
        assert_eq!(Mode::parse("yolo"), None);
    }

    /// A stand-in agent: answers each command line with an event.
    #[test]
    fn client_round_trip_with_a_fake_agent() {
        let Some(python) = engine::which("python3") else {
            return;
        };
        let script = r#"
import json, sys
print(json.dumps({"event": "hello", "protocol": 1}), flush=True)
for line in sys.stdin:
    cmd = json.loads(line)
    if cmd["cmd"] == "stop":
        print(json.dumps({"event": "stopped"}), flush=True)
        break
    print(json.dumps({"event": "mode", "mode": cmd.get("mode", "manual")}), flush=True)
"#;
        let command = AgentCommand {
            program: python,
            args: vec!["-c".into(), script.into()],
            env: vec![],
        };
        let (tx, rx) = channel();
        let mut client = AgentClient::spawn(&command, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        let next = || rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(next(), AgentEvent::Hello { protocol: 1 });
        client
            .send(&AgentCmd::SetMode { mode: Mode::Auto })
            .unwrap();
        assert_eq!(next(), AgentEvent::Mode { mode: Mode::Auto });
        client.stop(Duration::from_secs(5));
        assert_eq!(next(), AgentEvent::Stopped);
    }

    #[test]
    fn sessions_are_listed_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        for id in ["20261201-100000-aaaaaa", "20261217-090000-bbbbbb"] {
            let d = dir.path().join(".ptk/agent").join(id);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("session.json"), "{}").unwrap();
        }
        std::fs::create_dir_all(dir.path().join(".ptk/agent/stray")).unwrap();
        let s = sessions(dir.path());
        assert_eq!(s.len(), 2);
        assert!(s[0].ends_with("20261217-090000-bbbbbb"));
    }
}
