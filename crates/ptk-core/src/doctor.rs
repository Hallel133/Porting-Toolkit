//! Environment checks behind `ptk doctor` (and the GUI's Doctor view).
//!
//! Checks the tools ptk needs and, when asked, creates or updates the managed
//! Python environment for the engine (`uv venv` + an editable install of
//! `engine/`) in the per-user data directory.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;

use crate::engine::{EngineClient, engine_source_dir, which};
use crate::paths;
use crate::targets::TargetRegistry;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ok,
    Warn,
    Fail,
}

/// One line of the report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Check {
    pub name: String,
    pub status: Status,
    pub detail: String,
    /// What to do about a warning or failure.
    pub hint: Option<String>,
}

fn check(status: Status, name: &str, detail: impl Into<String>, hint: Option<&str>) -> Check {
    Check {
        name: name.into(),
        status,
        detail: detail.into(),
        hint: hint.filter(|_| status != Status::Ok).map(str::to_owned),
    }
}

/// First line of a command's output, if it ran successfully.
fn version_of(program: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = if out.stdout.is_empty() {
        out.stderr
    } else {
        out.stdout
    };
    String::from_utf8_lossy(&text)
        .lines()
        .next()
        .map(|l| l.trim().to_owned())
}

/// A tool on PATH, or in one of the usual install locations (`false`).
fn find_tool(name: &str, extra: &[PathBuf]) -> Option<(PathBuf, bool)> {
    if let Some(p) = which(name) {
        return Some((p, true));
    }
    extra
        .iter()
        .find(|p| p.is_file())
        .map(|p| (p.clone(), false))
}

fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn tail(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(3)..].join(" | ")
}

/// Runs every check. With `install`, also creates or updates the managed
/// engine environment.
pub fn run(install: bool) -> Vec<Check> {
    let mut out = Vec::new();
    let reg = TargetRegistry::builtin();
    let host = reg
        .host()
        .map(|t| t.name.clone())
        .unwrap_or_else(|| "not a built-in target".into());
    out.push(check(
        Status::Ok,
        "Platform",
        format!(
            "{} {} ({host})",
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
        None,
    ));
    if !cfg!(target_os = "macos") {
        out.push(check(
            Status::Warn,
            "Support",
            "ptk itself is tested on macOS so far (it exports Windows and Linux builds from a Mac)",
            None,
        ));
    }

    if cfg!(target_os = "macos") {
        out.push(match version_of(Path::new("xcode-select"), &["-p"]) {
            Some(p) => check(Status::Ok, "Xcode Command Line", p, None),
            None => check(
                Status::Fail,
                "Xcode Command Line",
                "not installed",
                Some("xcode-select --install"),
            ),
        });
    }

    out.push(
        match find_tool("clang", &[]).and_then(|(p, _)| version_of(&p, &["--version"])) {
            Some(v) => check(Status::Ok, "clang", v, None),
            None => check(
                Status::Fail,
                "clang",
                "not found",
                Some(if cfg!(target_os = "macos") {
                    "xcode-select --install"
                } else {
                    "install clang with your package manager"
                }),
            ),
        },
    );

    let cargo_bin = home().join(".cargo").join("bin");
    out.push(match find_tool("rustup", &[cargo_bin.join("rustup")]) {
        Some((p, on_path)) => {
            let v = version_of(&p, &["--version"]).unwrap_or_else(|| "installed".into());
            if on_path {
                check(Status::Ok, "rustup", v, None)
            } else {
                check(
                    Status::Warn,
                    "rustup",
                    format!("{v} (not on PATH)"),
                    Some("add ~/.cargo/bin to PATH"),
                )
            }
        }
        None => check(
            Status::Warn,
            "rustup",
            "not found (only needed to build ptk from source)",
            Some("https://rustup.rs"),
        ),
    });

    let uv = find_tool(
        "uv",
        &[
            home().join(".local/bin/uv"),
            home().join(".cargo/bin/uv"),
            PathBuf::from("/opt/homebrew/bin/uv"),
        ],
    );
    out.push(match &uv {
        Some((p, _)) => check(
            Status::Ok,
            "uv",
            version_of(p, &["--version"]).unwrap_or_else(|| p.display().to_string()),
            None,
        ),
        None => check(
            Status::Fail,
            "uv",
            "not found (manages the engine's Python)",
            Some("brew install uv   or   curl -LsSf https://astral.sh/uv/install.sh | sh"),
        ),
    });

    let source = engine_source_dir();
    out.push(match &source {
        Some(s) => check(Status::Ok, "Engine source", s.display().to_string(), None),
        None => check(
            Status::Fail,
            "Engine source",
            "not found",
            Some("set PTK_ENGINE_DIR to the engine/ folder of a Porting Toolkit checkout"),
        ),
    });

    let env_dir = paths::engine_env_dir();
    let python = paths::engine_env_python();
    if !install {
        out.push(if python.is_file() {
            check(
                Status::Ok,
                "Managed environment",
                env_dir.display().to_string(),
                None,
            )
        } else {
            check(
                Status::Warn,
                "Managed environment",
                format!("not created ({})", env_dir.display()),
                Some("run `ptk doctor` without --no-install"),
            )
        });
    } else if let (Some((uv, _)), Some(source)) = (&uv, &source) {
        out.push(install_env(uv, source, &env_dir, &python));
    }

    let mut tools = Vec::new();
    out.push(match EngineClient::start() {
        Ok(mut engine) => {
            let i = &engine.info;
            let c = check(
                Status::Ok,
                "Engine",
                format!(
                    "{} {}, Python {}, protocol {} ({})",
                    i.name, i.version, i.python, i.protocol, engine.command.origin
                ),
                None,
            );
            if let Ok(status) = crate::tools::status(&mut engine) {
                tools = tool_checks(&status);
            }
            let _ = engine.shutdown();
            c
        }
        Err(e) => check(
            Status::Fail,
            "Engine",
            e.to_string().lines().next().unwrap_or_default(),
            Some("run `ptk doctor` (needs uv), or set PTK_PYTHON to a Python 3.11+"),
        ),
    });

    out.extend(tools);
    out.push(agent_check(false));
    out.push(check(
        Status::Ok,
        "Data folder",
        paths::data_dir().display().to_string(),
        None,
    ));
    out
}

/// Advanced mode: is the Claude Agent SDK importable by the engine's
/// Python? With `install`, adds the engine's `agent` extra to the managed
/// environment (`uv pip install -e engine[agent]`).
pub fn agent_check(install: bool) -> Check {
    const NAME: &str = "Advanced agent";
    let command = match crate::engine::locate() {
        Ok(c) => c,
        Err(e) => {
            return check(
                Status::Fail,
                NAME,
                e.to_string().lines().next().unwrap_or_default(),
                Some("run `ptk doctor` first"),
            );
        }
    };
    let probe = || {
        let mut cmd = Command::new(&command.program);
        cmd.args([
            "-c",
            "import claude_agent_sdk, ptk_agent; print(claude_agent_sdk.__version__)",
        ]);
        for (k, v) in &command.env {
            cmd.env(k, v);
        }
        cmd.output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    let mut installed = probe();
    if installed.is_none() && install {
        let uv = which("uv");
        let source = engine_source_dir();
        match (uv, source) {
            (Some(uv), Some(source)) => {
                let out = Command::new(uv)
                    .args(["pip", "install", "--quiet", "--python"])
                    .arg(&command.program)
                    .arg("--editable")
                    .arg(format!("{}[agent]", source.display()))
                    .output();
                if let Ok(o) = &out
                    && !o.status.success()
                {
                    return check(
                        Status::Fail,
                        NAME,
                        format!("installing claude-agent-sdk failed: {}", tail(&o.stderr)),
                        Some("rerun with network access"),
                    );
                }
                installed = probe();
            }
            _ => {
                return check(
                    Status::Fail,
                    NAME,
                    "uv or the engine source folder was not found",
                    Some("install uv, then run `ptk doctor --agent`"),
                );
            }
        }
    }
    let key = match crate::secrets::key_source() {
        crate::secrets::KeySource::Environment => "API key from ANTHROPIC_API_KEY",
        crate::secrets::KeySource::Keychain => "API key in the Keychain",
        crate::secrets::KeySource::Missing => "no API key yet",
    };
    match installed {
        Some(v) => check(
            Status::Ok,
            NAME,
            format!("claude-agent-sdk {v}, {key}"),
            None,
        ),
        None => check(
            Status::Warn,
            NAME,
            "claude-agent-sdk is not installed (only needed for Advanced mode)",
            Some("run `ptk doctor --agent`, or press Set up in Settings > Advanced"),
        ),
    }
}

/// One line per compression tool (a missing tool is a warning: the files
/// it would handle are exported unchanged).
pub fn tool_checks(status: &crate::tools::ToolsStatus) -> Vec<Check> {
    status
        .tools
        .iter()
        .map(|t| match &t.found {
            Some(f) => check(
                Status::Ok,
                &t.id,
                format!(
                    "{} {} ({})",
                    f.version.as_deref().unwrap_or(""),
                    f.path,
                    t.purpose
                )
                .trim()
                .to_owned(),
                None,
            ),
            None => check(
                Status::Warn,
                &t.id,
                format!("not found: {} stays as it is", t.purpose),
                Some(&t.hint).filter(|h| !h.is_empty()).map(String::as_str),
            ),
        })
        .collect()
}

fn install_env(uv: &Path, source: &Path, env_dir: &Path, python: &Path) -> Check {
    const NAME: &str = "Managed environment";
    let created = !python.is_file();
    if created {
        match Command::new(uv)
            .args(["venv", "--quiet", "--python", ">=3.11"])
            .arg(env_dir)
            .output()
        {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                return check(
                    Status::Fail,
                    NAME,
                    format!("uv venv failed: {}", tail(&o.stderr)),
                    Some("check that uv can find or download Python 3.11+"),
                );
            }
            Err(e) => return check(Status::Fail, NAME, format!("could not run uv: {e}"), None),
        }
    }
    match Command::new(uv)
        .args(["pip", "install", "--quiet", "--python"])
        .arg(python)
        .arg("--editable")
        .arg(source)
        .output()
    {
        Ok(o) if o.status.success() => check(
            Status::Ok,
            NAME,
            format!(
                "{} {}",
                if created { "created" } else { "up to date" },
                env_dir.display()
            ),
            None,
        ),
        Ok(o) => check(
            Status::Fail,
            NAME,
            format!("installing the engine failed: {}", tail(&o.stderr)),
            Some("rerun with network access, or set PTK_PYTHON to a Python 3.11+"),
        ),
        Err(e) => check(Status::Fail, NAME, format!("could not run uv: {e}"), None),
    }
}
