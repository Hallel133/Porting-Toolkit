//! What the agent can do, and where.
//!
//! Paths are virtual: `project/...` is the open project (readable and, with
//! approval, writable) and `game/...` is the player's copy of the game
//! (read only, always). Nothing else on the computer can be named, and a
//! link that leads outside is refused.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ptk_core::convert::{self, human_size};
use ptk_core::engine::EngineClient;
use ptk_core::glob::glob_match;
use ptk_core::manifest::Manifest;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use walkdir::WalkDir;

/// Longest tool result sent to the model, in characters.
const MAX_OUTPUT: usize = 40_000;
/// Largest file `read_file` and `edit_file` load.
const MAX_TEXT_FILE: u64 = 8 << 20;
/// Largest file the searches read.
const MAX_SEARCH_FILE: u64 = 512 << 20;

/// The folders the agent works in.
#[derive(Clone, Debug)]
pub struct Workspace {
    project: PathBuf,
    game: Option<PathBuf>,
}

/// How much a tool call can change, which decides who approves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    /// Looks only: runs without asking.
    Read,
    /// Writes one file of the project (the old copy is kept).
    Edit,
    /// Runs a program or a build: always asks.
    Run,
}

/// A parsed, not yet executed tool call.
#[derive(Clone, Debug)]
pub enum Call {
    ProjectStatus,
    ListFiles(ListFiles),
    ReadFile(ReadFile),
    ReadBytes(ReadBytes),
    SearchFiles(SearchFiles),
    ExtractStrings(ExtractStrings),
    WriteFile(WriteFile),
    EditFile(EditFile),
    ExportProject(ExportProject),
    RunCommand(RunCommand),
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListFiles {
    pub path: String,
    #[serde(default)]
    pub pattern: Option<String>,
    #[serde(default)]
    pub recursive: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadFile {
    pub path: String,
    #[serde(default)]
    pub first_line: Option<usize>,
    #[serde(default)]
    pub lines: Option<usize>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadBytes {
    pub path: String,
    #[serde(default)]
    pub offset: u64,
    #[serde(default)]
    pub length: Option<usize>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchFiles {
    pub path: String,
    pub text: String,
    #[serde(default)]
    pub pattern: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractStrings {
    pub path: String,
    #[serde(default)]
    pub contains: Option<String>,
    #[serde(default)]
    pub min_length: Option<usize>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteFile {
    pub path: String,
    pub content: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditFile {
    pub path: String,
    pub old_text: String,
    pub new_text: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportProject {
    pub target: String,
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunCommand {
    pub command: String,
    pub reason: String,
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
}

/// What a finished call tells the model and the app.
#[derive(Clone, Debug, Default)]
pub struct Output {
    pub text: String,
    /// A project file that changed (relative, with `/`).
    pub changed: Option<String>,
}

impl From<String> for Output {
    fn from(text: String) -> Self {
        Output {
            text,
            changed: None,
        }
    }
}

pub type ToolResult = Result<Output, String>;

impl Call {
    pub fn parse(name: &str, input: &Value) -> Result<Call, String> {
        fn get<T: DeserializeOwned>(v: &Value) -> Result<T, String> {
            serde_json::from_value(v.clone()).map_err(|e| format!("invalid input: {e}"))
        }
        Ok(match name {
            "project_status" => Call::ProjectStatus,
            "list_files" => Call::ListFiles(get(input)?),
            "read_file" => Call::ReadFile(get(input)?),
            "read_bytes" => Call::ReadBytes(get(input)?),
            "search_files" => Call::SearchFiles(get(input)?),
            "extract_strings" => Call::ExtractStrings(get(input)?),
            "write_file" => Call::WriteFile(get(input)?),
            "edit_file" => Call::EditFile(get(input)?),
            "export_project" => Call::ExportProject(get(input)?),
            "run_command" => Call::RunCommand(get(input)?),
            _ => return Err(format!("there is no tool named {name}")),
        })
    }

    pub fn risk(&self) -> Risk {
        match self {
            Call::WriteFile(_) | Call::EditFile(_) => Risk::Edit,
            Call::ExportProject(_) | Call::RunCommand(_) => Risk::Run,
            _ => Risk::Read,
        }
    }

    /// One line for the transcript: the action and what it acts on.
    pub fn title(&self) -> (&'static str, String) {
        match self {
            Call::ProjectStatus => ("Project status", String::new()),
            Call::ListFiles(c) => ("List", with(&c.path, c.pattern.as_deref())),
            Call::ReadFile(c) => ("Read", c.path.clone()),
            Call::ReadBytes(c) => ("Read bytes", format!("{} at 0x{:x}", c.path, c.offset)),
            Call::SearchFiles(c) => ("Search", format!("\"{}\" in {}", c.text, c.path)),
            Call::ExtractStrings(c) => ("Strings", with(&c.path, c.contains.as_deref())),
            Call::WriteFile(c) => ("Write", c.path.clone()),
            Call::EditFile(c) => ("Edit", c.path.clone()),
            Call::ExportProject(c) => ("Export", c.target.clone()),
            Call::RunCommand(c) => ("Run", c.command.clone()),
        }
    }

    /// Everything that will happen, for the approval card: a diff, the new
    /// file, the whole command, or the export settings.
    pub fn detail(&self) -> String {
        match self {
            Call::EditFile(c) => {
                let mut out = String::new();
                for l in c.old_text.lines() {
                    out += &format!("- {l}\n");
                }
                for l in c.new_text.lines() {
                    out += &format!("+ {l}\n");
                }
                out
            }
            Call::WriteFile(c) => c.content.lines().map(|l| format!("+ {l}\n")).collect(),
            Call::RunCommand(c) => c.command.clone(),
            Call::ExportProject(c) => {
                let mut out = format!("target: {}\n", c.target);
                for (k, v) in &c.settings {
                    out += &format!("{k}={v}\n");
                }
                out
            }
            _ => String::new(),
        }
    }

    /// Why the model wants to run this (commands only).
    pub fn reason(&self) -> &str {
        match self {
            Call::RunCommand(c) => &c.reason,
            _ => "",
        }
    }
}

fn with(path: &str, extra: Option<&str>) -> String {
    match extra {
        Some(e) => format!("{path} ({e})"),
        None => path.to_owned(),
    }
}

/// Name, description and input schema of every tool, in a fixed order (the
/// list is part of the cached prompt prefix).
pub fn definitions() -> Vec<(&'static str, &'static str, Value)> {
    let path = json!({"type": "string", "description": "Starts with project/ or game/"});
    let schema = |props: Value, required: &[&str]| json!({"type": "object", "properties": props, "required": required, "additionalProperties": false});
    vec![
        (
            "project_status",
            "The open project: its manifest (ptk.json), the detected engine and how that engine is ported, its targets, and whether the game folder is available.",
            schema(json!({}), &[]),
        ),
        (
            "list_files",
            "Lists files and folders with their sizes. Set recursive for the whole tree; pattern is a glob on the path below `path`, such as **/*.dll.",
            schema(
                json!({"path": path, "pattern": {"type": "string"}, "recursive": {"type": "boolean"}}),
                &["path"],
            ),
        ),
        (
            "read_file",
            "Reads a text file with line numbers (the first 1500 lines unless first_line and lines say otherwise). Use read_bytes for binary files.",
            schema(
                json!({"path": path, "first_line": {"type": "integer", "description": "From 1"}, "lines": {"type": "integer"}}),
                &["path"],
            ),
        ),
        (
            "read_bytes",
            "Hex dump of part of a file, for headers and binary formats. length is at most 4096 (default 256).",
            schema(
                json!({"path": path, "offset": {"type": "integer"}, "length": {"type": "integer"}}),
                &["path"],
            ),
        ),
        (
            "search_files",
            "Finds exact text (ignoring ASCII case) in the files below a path, text and binary. Text matches show the line; binary matches show the byte offset.",
            schema(
                json!({"path": path, "text": {"type": "string"}, "pattern": {"type": "string", "description": "Glob on the path below `path`"}}),
                &["path", "text"],
            ),
        ),
        (
            "extract_strings",
            "Printable ASCII and UTF-16 strings of a binary file with their offsets. Use contains to filter: large files have many.",
            schema(
                json!({"path": path, "contains": {"type": "string"}, "min_length": {"type": "integer", "description": "Default 6"}}),
                &["path"],
            ),
        ),
        (
            "write_file",
            "Creates or replaces a file in project/. The user approves it and the previous copy is kept. Prefer edit_file for changes to an existing file.",
            schema(
                json!({"path": path, "content": {"type": "string"}}),
                &["path", "content"],
            ),
        ),
        (
            "edit_file",
            "Replaces old_text with new_text in a project/ text file. old_text must occur exactly once, so include enough surrounding text. The user approves it and the previous copy is kept.",
            schema(
                json!({"path": path, "old_text": {"type": "string"}, "new_text": {"type": "string"}}),
                &["path", "old_text", "new_text"],
            ),
        ),
        (
            "export_project",
            "Runs Porting Toolkit's export plugin for a target, such as macos-arm64 or web, and returns what it built or why it failed. The user approves it. settings are the plugin's key=value settings.",
            schema(
                json!({"target": {"type": "string"}, "settings": {"type": "object", "additionalProperties": {"type": "string"}}}),
                &["target"],
            ),
        ),
        (
            "run_command",
            "Runs a shell command in the project folder, for tools such as file, otool, nm, objdump or python3. $GAME is the game folder. The user reads the exact command and approves it every time, so keep it short and readable. No network; files can be written only inside the project.",
            schema(
                json!({"command": {"type": "string"}, "reason": {"type": "string", "description": "One plain sentence the user reads before approving"}, "timeout_seconds": {"type": "integer", "description": "Default 120, at most 600"}}),
                &["command", "reason"],
            ),
        ),
    ]
}

impl Workspace {
    pub fn new(project: &Path, game: Option<&Path>) -> Result<Self, String> {
        let canon = |p: &Path| {
            p.canonicalize()
                .map_err(|e| format!("{}: {e}", p.display()))
        };
        Ok(Workspace {
            project: canon(project)?,
            // A game on a drive that is not connected: work without it.
            game: game.and_then(|g| canon(g).ok()),
        })
    }

    pub fn has_game(&self) -> bool {
        self.game.is_some()
    }

    /// The real path of a virtual one, checked against its root.
    fn resolve(&self, path: &str, write: bool) -> Result<PathBuf, String> {
        let path = path.trim().trim_start_matches("./");
        let (root_name, rest) = path.split_once('/').unwrap_or((path, ""));
        let root = match root_name {
            "project" => &self.project,
            "game" if write => return Err("the game folder is read only".into()),
            "game" => self
                .game
                .as_ref()
                .ok_or("the game folder is not available (import or scan the game first)")?,
            _ => return Err(format!("{path}: paths start with project/ or game/")),
        };
        let rest = Path::new(rest);
        if rest
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
        {
            return Err(format!("{path}: .. and absolute paths are not allowed"));
        }
        let full = root.join(rest);
        if !write {
            let real = full
                .canonicalize()
                .map_err(|_| format!("{path}: not found"))?;
            return if real.starts_with(root) {
                Ok(real)
            } else {
                Err(format!("{path} is a link that leads outside the folder"))
            };
        }
        // For writing, the nearest existing parent decides where it lands.
        let mut probe = full.as_path();
        while fs::symlink_metadata(probe).is_err() {
            probe = probe.parent().ok_or("no parent folder")?;
        }
        let real = probe
            .canonicalize()
            .map_err(|_| format!("{path} is a broken link"))?;
        let inside = real.starts_with(root);
        let in_game = self.game.as_ref().is_some_and(|g| real.starts_with(g));
        if !inside || in_game {
            return Err(format!("{path} leads outside the project"));
        }
        if rest.components().next() == Some(Component::Normal(BACKUPS.as_ref())) {
            return Err("the backups cannot be changed".into());
        }
        if full == *root || full.is_dir() {
            return Err(format!("{path} is a folder"));
        }
        Ok(full)
    }

    /// Runs a call. Blocking; `stop` ends a running command.
    pub fn run(
        &self,
        call: &Call,
        stop: &AtomicBool,
        progress: &mut dyn FnMut(&str),
    ) -> ToolResult {
        let out = match call {
            Call::ProjectStatus => self.status().map(Output::from),
            Call::ListFiles(c) => self.list(c).map(Output::from),
            Call::ReadFile(c) => self.read(c).map(Output::from),
            Call::ReadBytes(c) => self.bytes(c).map(Output::from),
            Call::SearchFiles(c) => self.search(c, stop).map(Output::from),
            Call::ExtractStrings(c) => self.strings(c).map(Output::from),
            Call::WriteFile(c) => self.write(&c.path, &c.content),
            Call::EditFile(c) => self.edit(c),
            Call::ExportProject(c) => self.export(c, progress).map(Output::from),
            Call::RunCommand(c) => self.command(c, stop).map(Output::from),
        };
        out.map(|mut o| {
            o.text = clip(&self.hide_paths(o.text));
            o
        })
        .map_err(|e| clip(&self.hide_paths(e)))
    }

    /// Real folder names (which hold the user's name) become virtual ones.
    fn hide_paths(&self, text: String) -> String {
        let mut text = text;
        if let Some(g) = &self.game {
            text = text.replace(&g.display().to_string(), "game");
        }
        text = text.replace(&self.project.display().to_string(), "project");
        if let Some(home) = std::env::var_os("HOME").filter(|h| h.len() > 1) {
            text = text.replace(&*home.to_string_lossy(), "~");
        }
        text
    }

    fn status(&self) -> Result<String, String> {
        let m = Manifest::load(&self.project).map_err(|e| e.to_string())?;
        let mut out = serde_json::to_string_pretty(&m).map_err(|e| e.to_string())?;
        if let Some(r) = ptk_core::routes::route_for(m.game.engine.as_deref()) {
            out += &format!(
                "\n\nPorting route: {} ({}). {}",
                r.name,
                r.kind.label(),
                r.how
            );
        }
        out += if self.has_game() {
            "\nThe game folder is available as game/."
        } else {
            "\nThe game folder is not available."
        };
        Ok(out)
    }

    fn list(&self, c: &ListFiles) -> Result<String, String> {
        const LIMIT: usize = 500;
        let dir = self.resolve(&c.path, false)?;
        if dir.is_file() {
            let len = fs::metadata(&dir).map_err(|e| e.to_string())?.len();
            return Ok(format!("{}  {}", c.path, human_size(len)));
        }
        let depth = if c.recursive || c.pattern.is_some() {
            64
        } else {
            1
        };
        let (mut out, mut shown, mut total) = (String::new(), 0, 0);
        for e in WalkDir::new(&dir)
            .min_depth(1)
            .max_depth(depth)
            .sort_by_file_name()
        {
            let Ok(e) = e else { continue };
            let rel = slashed(e.path().strip_prefix(&dir).unwrap_or(e.path()));
            if c.pattern.as_ref().is_some_and(|p| !glob_match(p, &rel)) {
                continue;
            }
            total += 1;
            if shown < LIMIT {
                shown += 1;
                let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                out += &if e.file_type().is_dir() {
                    format!("{rel}/\n")
                } else if e.file_type().is_symlink() {
                    format!("{rel}  (link)\n")
                } else {
                    format!("{rel}  {}\n", human_size(size))
                };
            }
        }
        if total == 0 {
            return Ok("Nothing found.".into());
        }
        if total > shown {
            out += &format!("... {} more; narrow it with pattern\n", total - shown);
        }
        Ok(out)
    }

    fn text(&self, path: &Path, name: &str) -> Result<String, String> {
        let len = fs::metadata(path)
            .map_err(|e| format!("{name}: {e}"))?
            .len();
        if path.is_dir() {
            return Err(format!("{name} is a folder; use list_files"));
        }
        if len > MAX_TEXT_FILE {
            return Err(format!(
                "{name} is {}; use search_files or read_bytes",
                human_size(len)
            ));
        }
        let data = fs::read(path).map_err(|e| format!("{name}: {e}"))?;
        // Zero bytes are valid UTF-8, but mean a binary file.
        String::from_utf8(data)
            .ok()
            .filter(|t| !t.contains('\0'))
            .ok_or_else(|| format!("{name} is not UTF-8 text; use read_bytes or extract_strings"))
    }

    fn read(&self, c: &ReadFile) -> Result<String, String> {
        let text = self.text(&self.resolve(&c.path, false)?, &c.path)?;
        let first = c.first_line.unwrap_or(1).max(1);
        let count = c.lines.unwrap_or(1500).clamp(1, 5000);
        let total = text.lines().count();
        let mut out: String = text
            .lines()
            .enumerate()
            .skip(first - 1)
            .take(count)
            .map(|(i, l)| format!("{}\t{l}\n", i + 1))
            .collect();
        if out.is_empty() {
            return Ok(format!("(no lines here; the file has {total})"));
        }
        if first - 1 + count < total {
            out += &format!("... the file has {total} lines\n");
        }
        Ok(out)
    }

    fn bytes(&self, c: &ReadBytes) -> Result<String, String> {
        let path = self.resolve(&c.path, false)?;
        let err = |e: std::io::Error| format!("{}: {e}", c.path);
        let mut f = fs::File::open(&path).map_err(err)?;
        let len = f.metadata().map_err(err)?.len();
        f.seek(SeekFrom::Start(c.offset)).map_err(err)?;
        let mut data = Vec::new();
        f.take(c.length.unwrap_or(256).clamp(1, 4096) as u64)
            .read_to_end(&mut data)
            .map_err(err)?;
        let mut out = format!("size {len} bytes\n");
        for (i, row) in data.chunks(16).enumerate() {
            let hex: Vec<String> = row.iter().map(|b| format!("{b:02x}")).collect();
            let chars: String = row
                .iter()
                .map(|b| {
                    if (32..127).contains(b) {
                        *b as char
                    } else {
                        '.'
                    }
                })
                .collect();
            out += &format!(
                "{:08x}  {:<47}  {chars}\n",
                c.offset + i as u64 * 16,
                hex.join(" ")
            );
        }
        Ok(out)
    }

    fn search(&self, c: &SearchFiles, stop: &AtomicBool) -> Result<String, String> {
        const LIMIT: usize = 200;
        if c.text.is_empty() {
            return Err("text is empty".into());
        }
        let root = self.resolve(&c.path, false)?;
        let needle = c.text.to_ascii_lowercase().into_bytes();
        let (mut out, mut hits, mut skipped) = (String::new(), 0, 0);
        'files: for e in WalkDir::new(&root).sort_by_file_name() {
            if stop.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            let Ok(e) = e else { continue };
            if !e.file_type().is_file() {
                continue;
            }
            let rel = slashed(e.path().strip_prefix(&root).unwrap_or(e.path()));
            if c.pattern.as_ref().is_some_and(|p| !glob_match(p, &rel)) {
                continue;
            }
            if e.metadata().map(|m| m.len()).unwrap_or(0) > MAX_SEARCH_FILE {
                skipped += 1;
                continue;
            }
            let Ok(data) = fs::read(e.path()) else {
                skipped += 1;
                continue;
            };
            let name = if rel.is_empty() { c.path.clone() } else { rel };
            let binary = data[..data.len().min(4096)].contains(&0);
            let (mut line, mut counted) = (1, 0);
            for (in_file, at) in find_all(&data, &needle).enumerate() {
                if hits == LIMIT {
                    out += "... more matches; narrow the search\n";
                    break 'files;
                }
                if in_file == 20 {
                    out += &format!("{name}: ... more in this file\n");
                    break;
                }
                hits += 1;
                if binary {
                    let end = (at + 80).min(data.len());
                    let around: String = data[at..end]
                        .iter()
                        .map(|b| {
                            if (32..127).contains(b) {
                                *b as char
                            } else {
                                '.'
                            }
                        })
                        .collect();
                    out += &format!("{name} @0x{at:x}: {around}\n");
                } else {
                    line += data[counted..at].iter().filter(|b| **b == b'\n').count();
                    counted = at;
                    let start = data[..at]
                        .iter()
                        .rposition(|b| *b == b'\n')
                        .map_or(0, |i| i + 1);
                    let end = data[at..]
                        .iter()
                        .position(|b| *b == b'\n')
                        .map_or(data.len(), |i| at + i);
                    let l: String = String::from_utf8_lossy(&data[start..end])
                        .trim()
                        .chars()
                        .take(240)
                        .collect();
                    out += &format!("{name}:{line}: {l}\n");
                }
            }
        }
        if hits == 0 {
            out = "No matches.\n".into();
        }
        if skipped > 0 {
            out += &format!("({skipped} files were too large or unreadable)\n");
        }
        Ok(out)
    }

    fn strings(&self, c: &ExtractStrings) -> Result<String, String> {
        const LIMIT: usize = 600;
        let path = self.resolve(&c.path, false)?;
        let len = fs::metadata(&path).map_err(|e| e.to_string())?.len();
        if path.is_dir() || len > MAX_SEARCH_FILE {
            return Err(format!("{}: a folder or too large", c.path));
        }
        let data = fs::read(&path).map_err(|e| e.to_string())?;
        let min = c.min_length.unwrap_or(6).max(4);
        let want = c.contains.as_ref().map(|s| s.to_lowercase());
        let (mut out, mut n, mut total) = (String::new(), 0, 0);
        for step in [1usize, 2] {
            let mut i = 0;
            while i < data.len() {
                let start = i;
                let mut s = String::new();
                while i < data.len()
                    && (32..127).contains(&data[i])
                    && (step == 1 || data.get(i + 1) == Some(&0))
                {
                    s.push(data[i] as char);
                    i += step;
                }
                if s.len() >= min && want.as_ref().is_none_or(|w| s.to_lowercase().contains(w)) {
                    total += 1;
                    if n < LIMIT {
                        n += 1;
                        let s: String = s.chars().take(300).collect();
                        let wide = if step == 2 { " (UTF-16)" } else { "" };
                        out += &format!("0x{start:08x}{wide}  {s}\n");
                    }
                }
                i = i.max(start + 1);
            }
        }
        if total == 0 {
            return Ok("No strings found.".into());
        }
        if total > n {
            out += &format!("... {} more; use contains\n", total - n);
        }
        Ok(out)
    }

    fn write(&self, path: &str, content: &str) -> ToolResult {
        let full = self.resolve(path, true)?;
        let rel = slashed(full.strip_prefix(&self.project).unwrap_or(&full));
        if rel == "ptk.json" {
            Manifest::from_slice(content.as_bytes(), &full)
                .map_err(|e| format!("this would break ptk.json: {e}"))?;
        }
        let existed = full.exists();
        if existed {
            self.back_up(&full, &rel)?;
        }
        if let Some(dir) = full.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("{path}: {e}"))?;
        }
        fs::write(&full, content).map_err(|e| format!("{path}: {e}"))?;
        Ok(Output {
            text: format!(
                "{} {path} ({} lines)",
                if existed { "Updated" } else { "Created" },
                content.lines().count()
            ),
            changed: Some(rel),
        })
    }

    fn edit(&self, c: &EditFile) -> ToolResult {
        let text = self.text(&self.resolve(&c.path, true)?, &c.path)?;
        if c.old_text.is_empty() {
            return Err("old_text is empty".into());
        }
        match text.matches(&c.old_text).count() {
            1 => self.write(&c.path, &text.replacen(&c.old_text, &c.new_text, 1)),
            0 => Err(format!(
                "old_text is not in {}; read the file again",
                c.path
            )),
            n => Err(format!(
                "old_text occurs {n} times in {}; include more text",
                c.path
            )),
        }
    }

    /// Keeps the previous copy in `.agent-backups/<time>/` (never packed).
    fn back_up(&self, full: &Path, rel: &str) -> Result<(), String> {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let to = self
            .project
            .join(BACKUPS)
            .join(millis.to_string())
            .join(rel);
        let dir = to.parent().expect("backup has a parent");
        fs::create_dir_all(dir)
            .and_then(|_| fs::copy(full, &to).map(|_| ()))
            .map_err(|e| format!("the old copy could not be kept, so nothing was changed: {e}"))
    }

    fn export(&self, c: &ExportProject, progress: &mut dyn FnMut(&str)) -> Result<String, String> {
        let opts = convert::ExportOptions {
            settings: c.settings.clone(),
            ..Default::default()
        };
        let mut engine = EngineClient::start().map_err(|e| e.to_string())?;
        let mut log = Vec::new();
        let r = convert::export(
            &mut engine,
            &self.project,
            &c.target,
            &opts,
            &mut |e| match e {
                convert::Event::Progress { message, .. } => progress(&message),
                convert::Event::Log { warning, message } => {
                    log.push(if warning {
                        format!("warning: {message}")
                    } else {
                        message
                    });
                }
            },
        );
        let _ = engine.shutdown();
        let tail = log[log.len().saturating_sub(60)..].join("\n");
        match r {
            Ok(r) => Ok(format!(
                "Export finished with {} {}.\n{}\nOutputs:\n{}\nWarnings:\n{}\nLog:\n{tail}",
                r.plugin_id,
                r.plugin_version,
                r.summary,
                r.outputs
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
                r.warnings.join("\n"),
            )),
            Err(e) => Err(format!("the export failed: {e}\nLog:\n{tail}")),
        }
    }

    fn command(&self, c: &RunCommand, stop: &AtomicBool) -> Result<String, String> {
        let limit = Duration::from_secs(c.timeout_seconds.unwrap_or(120).clamp(1, 600));
        let mut cmd = self.shell(&c.command);
        cmd.current_dir(&self.project).stdin(Stdio::null());
        if let Some(g) = &self.game {
            cmd.env("GAME", g);
        }
        // The command must never see the API key or sign-in.
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("ANTHROPIC_") {
                cmd.env_remove(k);
            }
        }
        // Output goes to files, so a chatty or background process can
        // neither fill a pipe nor keep one open.
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let file = tmp.path().join("output");
        let out = fs::File::create(&file).map_err(|e| e.to_string())?;
        cmd.stdout(out.try_clone().map_err(|e| e.to_string())?)
            .stderr(out);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd.spawn().map_err(|e| format!("could not run it: {e}"))?;
        let started = Instant::now();
        let end = loop {
            if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
                break match s.code() {
                    Some(0) => Ok(()),
                    Some(n) => Err(format!("exit code {n}")),
                    None => Err("ended by a signal".into()),
                };
            }
            let why = if stop.load(Ordering::Relaxed) {
                "stopped by the user".to_owned()
            } else if started.elapsed() > limit {
                format!("stopped after {} seconds", limit.as_secs())
            } else {
                std::thread::sleep(Duration::from_millis(40));
                continue;
            };
            kill_tree(&mut child);
            break Err(why);
        };
        let text = read_ends(&file);
        match end {
            Ok(()) if text.trim().is_empty() => Ok("Done, no output.".into()),
            Ok(()) => Ok(text),
            Err(why) => Err(format!("{why}\n{text}")),
        }
    }

    /// The shell; on macOS inside a sandbox without network that can write
    /// only to the project and the temporary folder.
    #[cfg(target_os = "macos")]
    fn shell(&self, command: &str) -> Command {
        let quote = |p: &Path| {
            let s = p.display().to_string();
            format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
        };
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let tmp = std::env::temp_dir()
            .canonicalize()
            .unwrap_or_else(|_| std::env::temp_dir());
        let mut profile = format!(
            "(version 1)(allow default)(deny network*)(deny file-write*)\
             (allow file-write* (subpath {}) (subpath {}) (literal \"/dev/null\") (literal \"/dev/tty\"))\
             (deny file-write* (subpath {}))",
            quote(&self.project),
            quote(&tmp),
            quote(&self.project.join(BACKUPS)),
        );
        if let Some(g) = &self.game {
            profile += &format!("(deny file-write* (subpath {}))", quote(g));
        }
        for secret in [
            ".ssh",
            ".aws",
            ".gnupg",
            ".netrc",
            ".config",
            "Library/Keychains",
            "Library/Cookies",
        ] {
            profile += &format!("(deny file-read* (subpath {}))", quote(&home.join(secret)));
        }
        let mut cmd = Command::new("/usr/bin/sandbox-exec");
        cmd.arg("-p").arg(profile).args(["/bin/sh", "-c", command]);
        cmd
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn shell(&self, command: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", command]);
        cmd
    }

    #[cfg(windows)]
    fn shell(&self, command: &str) -> Command {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", command]);
        cmd
    }
}

/// Whether commands are confined by the system (shown on the approval card).
pub const COMMANDS_SANDBOXED: bool = cfg!(target_os = "macos");

const BACKUPS: &str = ".agent-backups";

fn kill_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    let _ = Command::new("/bin/kill")
        .args(["-KILL", "--", &format!("-{}", child.id())])
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

/// The beginning and the end of a possibly huge output file.
fn read_ends(path: &Path) -> String {
    let half = MAX_OUTPUT as u64;
    let Ok(mut f) = fs::File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut data = Vec::new();
    if len <= half * 2 {
        let _ = f.read_to_end(&mut data);
    } else {
        let _ = f.by_ref().take(half).read_to_end(&mut data);
        let _ = f.seek(SeekFrom::End(-(half as i64)));
        let _ = f.read_to_end(&mut data);
    }
    String::from_utf8_lossy(&data).into_owned()
}

fn clip(text: &str) -> String {
    let n = text.chars().count();
    if n <= MAX_OUTPUT {
        return text.to_owned();
    }
    let head: String = text.chars().take(MAX_OUTPUT / 2).collect();
    let tail: String = text.chars().skip(n - MAX_OUTPUT / 2).collect();
    format!(
        "{head}\n... {} characters left out ...\n{tail}",
        n - MAX_OUTPUT
    )
}

fn slashed(p: &Path) -> String {
    p.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Positions of `needle` (already lower case), ignoring ASCII case.
fn find_all<'a>(data: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    let (a, b) = (needle[0], needle[0].to_ascii_uppercase());
    let mut at = 0;
    std::iter::from_fn(move || {
        while at + needle.len() <= data.len() {
            let i = at;
            at += 1;
            if (data[i] == a || data[i] == b)
                && data[i..i + needle.len()].eq_ignore_ascii_case(needle)
            {
                at = i + needle.len();
                return Some(i);
            }
        }
        None
    })
}
