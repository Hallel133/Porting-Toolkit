//! `ptk agent`: the Advanced agent in the terminal.
//!
//! Type a message and press Enter. Lines starting with `/` are commands:
//! `/mode auto|manual|plan`, `/attach PATH`, `/undo`, `/changes`, `/patch [NAME]`,
//! `/skill NAME`, `/stop` (interrupt the turn), `/quit`.
//! When the agent asks for approval, answer `y` (yes), `a` (always for this
//! tool), `n` (no) or anything else (no, with that as the reason).

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use anyhow::{Context, bail};
use ptk_core::agent::{AgentClient, AgentCmd, AgentEvent, Mode};
use ptk_core::manifest::Manifest;
use ptk_core::settings::AppSettings;

use crate::style::Style;

pub struct Args {
    pub game: Option<PathBuf>,
    pub project: Option<PathBuf>,
    pub mode: Option<String>,
    pub model: Option<String>,
    pub budget: Option<f64>,
    pub resume: Option<PathBuf>,
}

enum Waiting {
    Nothing,
    Permission(String),
    Plan(String),
}

pub fn run(style: &Style, args: Args) -> anyhow::Result<ExitCode> {
    let settings = AppSettings::load();
    let mode = match &args.mode {
        Some(m) => {
            Mode::parse(m).with_context(|| format!("unknown mode {m} (auto, manual, plan)"))?
        }
        None => settings.agent_mode.unwrap_or_default(),
    };
    let project = args
        .project
        .clone()
        .filter(|p| p.join("ptk.json").is_file());
    let manifest = project.as_deref().and_then(|p| Manifest::load(p).ok());
    let game = match (&args.game, &project) {
        (Some(g), _) => g.clone(),
        (None, Some(p)) => ptk_core::convert::game_for(p, None)?,
        (None, None) if args.resume.is_some() => PathBuf::new(),
        _ => bail!("give the game folder, or --project with a known game"),
    };

    let (tx, rx) = channel();
    let mut client = AgentClient::start(move |e| {
        let _ = tx.send(e);
    })?;
    client.send(&AgentCmd::Start {
        game: absolute(&game),
        project: project.as_deref().map(absolute),
        session: args.resume.as_deref().map(absolute),
        mode,
        model: args.model.clone().unwrap_or_else(|| settings.agent_model()),
        budget_usd: args.budget.or(settings.agent_budget_usd),
        content_license: manifest
            .as_ref()
            .and_then(|m| m.game.content_license.clone()),
        porting_permission: manifest
            .as_ref()
            .and_then(|m| m.porting_permission().map(str::to_owned)),
        engine: manifest.as_ref().and_then(|m| m.game.engine.clone()),
    })?;

    println!("{}", style.heading("ptk agent"));
    let mut waiting = Waiting::Nothing;
    if !drain(style, &rx, &mut waiting, true) {
        return Ok(ExitCode::FAILURE);
    }
    println!(
        "{}",
        style.dim("Type a message. /mode auto|manual|plan, /attach PATH, /undo, /changes, /patch, /skill NAME, /stop, /quit")
    );

    let stdin = std::io::stdin();
    let mut attachments: Vec<PathBuf> = Vec::new();
    loop {
        print!("{} ", style.accent("›"));
        std::io::stdout().flush()?;
        let mut line = String::new();
        if stdin.lock().read_line(&mut line)? == 0 {
            break;
        }
        let line = line.trim().to_owned();
        let cmd = match std::mem::replace(&mut waiting, Waiting::Nothing) {
            Waiting::Permission(id) => Some(answer(id, &line, None)),
            Waiting::Plan(id) => {
                let mode = match line.as_str() {
                    "a" | "auto" => Some(Mode::Auto),
                    "y" | "m" | "manual" => Some(Mode::Manual),
                    _ => None,
                };
                Some(answer(id, if mode.is_some() { "y" } else { &line }, mode))
            }
            Waiting::Nothing => None,
        };
        if let Some(cmd) = cmd {
            client.send(&cmd)?;
        } else if let Some(rest) = line.strip_prefix('/') {
            let (word, arg) = rest.split_once(' ').unwrap_or((rest, ""));
            let arg = arg.trim();
            match word {
                "quit" | "exit" => break,
                "mode" => match Mode::parse(arg) {
                    Some(mode) => client.send(&AgentCmd::SetMode { mode })?,
                    None => println!("{}", style.yellow("modes: auto, manual, plan")),
                },
                "attach" => {
                    let p = PathBuf::from(arg);
                    if p.is_file() {
                        println!("{}", style.dim(format!("will attach {}", p.display())));
                        attachments.push(absolute(&p));
                    } else {
                        println!("{}", style.yellow(format!("{arg} is not a file")));
                    }
                    continue;
                }
                "undo" => client.send(&AgentCmd::UndoTurn)?,
                "changes" => client.send(&AgentCmd::Changes)?,
                "patch" => client.send(&AgentCmd::SavePatch {
                    name: (!arg.is_empty()).then(|| arg.to_owned()),
                })?,
                "skill" => client.send(&AgentCmd::SaveSkill {
                    name: arg.to_owned(),
                    description: String::new(),
                })?,
                "stop" => client.send(&AgentCmd::Interrupt)?,
                _ => {
                    println!("{}", style.yellow(format!("unknown command /{word}")));
                    continue;
                }
            }
        } else if line.is_empty() {
            continue;
        } else {
            client.send(&AgentCmd::Message {
                text: line,
                attachments: std::mem::take(&mut attachments),
            })?;
        }
        if !drain(style, &rx, &mut waiting, false) {
            break;
        }
    }
    client.stop(Duration::from_secs(5));
    Ok(ExitCode::SUCCESS)
}

fn answer(id: String, line: &str, mode: Option<Mode>) -> AgentCmd {
    let (allow, always) = match line {
        "y" | "yes" => (true, false),
        "a" | "always" => (true, true),
        _ => (false, false),
    };
    let reason = (!allow && !matches!(line, "n" | "no" | "")).then(|| line.to_owned());
    AgentCmd::Permission {
        id,
        allow,
        always,
        mode,
        reason,
        interrupt: false,
    }
}

/// Prints events until the agent waits for the owner. False when it stopped.
fn drain(style: &Style, rx: &Receiver<AgentEvent>, waiting: &mut Waiting, starting: bool) -> bool {
    let mut streamed = false;
    loop {
        let Ok(event) = rx.recv() else { return false };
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
                println!("  session  {}", root.display());
                println!("  mode     {}   model {model}", mode.label());
                println!("  skills   {}", skills.join(", "));
                if !git {
                    println!("  {}", style.yellow("git was not found: Undo turn is off"));
                } else if untracked_big > 0 {
                    println!(
                        "  {}",
                        style.dim(format!(
                            "{untracked_big} large file(s) are not covered by Undo"
                        ))
                    );
                }
                if starting {
                    return true;
                }
            }
            AgentEvent::Refused { reason } => {
                println!("{} {reason}", style.fail());
                return false;
            }
            AgentEvent::TextDelta { text } => {
                streamed = true;
                print!("{text}");
                let _ = std::io::stdout().flush();
            }
            AgentEvent::Text { text } => {
                if streamed {
                    println!();
                } else {
                    println!("{text}");
                }
                streamed = false;
            }
            AgentEvent::ToolUse { name, summary, .. } => {
                println!(
                    "  {} {} {}",
                    style.cyan("▸"),
                    style.bold(&name),
                    style.dim(&summary)
                );
            }
            AgentEvent::ToolResult {
                is_error, preview, ..
            } if is_error => {
                let first = preview.lines().next().unwrap_or_default().to_owned();
                println!("    {}", style.red(first));
            }
            AgentEvent::ToolResult { .. } => {}
            AgentEvent::PermissionRequest {
                id,
                tool,
                summary,
                preview,
                reason,
            } => {
                println!("\n{} {} {}", style.warn(), style.bold(&tool), summary);
                if !reason.is_empty() {
                    println!("  {}", style.yellow(format!("needs you: {reason}")));
                }
                for l in preview.lines().take(40) {
                    println!("  {}", style.dim(l));
                }
                println!("  allow? [y]es / [a]lways for {tool} / [n]o (or type a reason)");
                *waiting = Waiting::Permission(id);
                return true;
            }
            AgentEvent::Plan { id, markdown } => {
                println!("\n{}\n{markdown}\n", style.heading("Plan"));
                println!("  approve and continue in [m]anual or [a]uto, or type what to change");
                *waiting = Waiting::Plan(id);
                return true;
            }
            AgentEvent::TurnDone {
                cost_usd,
                changed,
                is_error,
                subtype,
                ..
            } => {
                let cost = cost_usd.map(|c| format!("${c:.2}")).unwrap_or_default();
                let what = if changed {
                    "files changed, turn saved"
                } else {
                    "no file changes"
                };
                let mark = if is_error { style.warn() } else { style.ok() };
                println!("{mark} {} {cost} {}", style.dim(what), style.dim(subtype));
                return true;
            }
            AgentEvent::Mode { mode } => println!("  mode → {}", mode.label()),
            AgentEvent::Undone { what } => {
                println!("{} undone: {what}", style.ok());
                return true;
            }
            AgentEvent::PatchSaved {
                path,
                files,
                binary_skipped,
            } => {
                println!(
                    "{} patch {} ({} file(s))",
                    style.ok(),
                    path.display(),
                    files.len()
                );
                if !binary_skipped.is_empty() {
                    println!(
                        "  {}",
                        style.dim(format!(
                            "not in the patch (binary): {}",
                            binary_skipped.join(", ")
                        ))
                    );
                }
                return true;
            }
            AgentEvent::SkillSaved { path } => {
                println!("{} skill saved: {}", style.ok(), path.display())
            }
            AgentEvent::Changes { files, .. } => {
                if files.is_empty() {
                    println!("  no changes from the original copy");
                }
                for f in files {
                    let kind = if f.binary {
                        "binary".to_owned()
                    } else {
                        format!("+{} -{}", f.added, f.removed)
                    };
                    println!("  {:<12} {}", style.dim(kind), f.path);
                }
                return true;
            }
            AgentEvent::Attached { path, .. } => {
                println!("  {}", style.dim(format!("attached {path}")))
            }
            AgentEvent::Error { message, fatal } => {
                println!("{} {message}", style.fail());
                if fatal {
                    return false;
                }
                if !starting {
                    return true;
                }
            }
            AgentEvent::Stopped => return false,
        }
    }
}

fn absolute(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_owned())
}
