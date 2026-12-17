"""What the Advanced agent may touch, and which games it may work on.

The agent works on a copy of a game the owner has (see ``workspace``). These
rules keep it there and keep Porting Toolkit a tool, not a way around a
game's protection (``docs/legal.md``):

- Writes go only to the session folder (the game copy, uploads, notes).
- Reads go only to the session folder and the toolkit's own engine and
  plugins, so the agent cannot read keychains, SSH keys or other projects.
- Commands that reach the network or install software always need the
  owner's approval, in every mode.
- Console packages and native-code engines are refused unless the project
  declares that the game is the owner's own work or openly licensed, or
  records the rights holder's permission to port it
  (``game.porting_permission``). Permission to port is not permission to
  redistribute: ``ptk pack`` still refuses the game's files.
"""

from __future__ import annotations

import json
import os
import re
import shlex
from dataclasses import dataclass
from pathlib import Path

# Files that mark a console package or dump. Names only: the agent never
# opens them to decide.
CONSOLE_MARKERS: dict[str, tuple[str, ...]] = {
    "Xbox": ("MicrosoftGame.Config", "*.xvd", "*.xvc", "microsoft_gameconfig.bin"),
    "PlayStation": ("eboot.bin", "param.sfo", "sce_sys", "*.pkg"),
    "Nintendo Switch": ("*.nsp", "*.xci", "*.nca", "main.npdm"),
}

# Engine catalog statuses whose game logic is native machine code.
NATIVE_STATUSES = {"closed"}

# Must match ptk-core `manifest::REDISTRIBUTABLE_LICENSES` (a test checks).
OWN_WORK = "LicenseRef-Own-Work"
OPEN_LICENSES = {
    OWN_WORK, "0BSD", "AGPL-3.0-only", "AGPL-3.0-or-later", "Apache-2.0",
    "BSD-2-Clause", "BSD-3-Clause", "BSL-1.0", "CC-BY-4.0", "CC-BY-SA-4.0",
    "CC0-1.0", "GPL-2.0-only", "GPL-2.0-or-later", "GPL-3.0-only",
    "GPL-3.0-or-later", "ISC", "LGPL-2.1-only", "LGPL-2.1-or-later",
    "LGPL-3.0-only", "LGPL-3.0-or-later", "MIT", "MPL-2.0", "OFL-1.1",
    "Unlicense", "Zlib",
}

WRITE_TOOLS = {"Write", "Edit", "MultiEdit", "NotebookEdit"}
READ_TOOLS = {"Read", "Grep", "Glob", "LS"}

_NETWORK = re.compile(
    r"(^|[\s;&|(`])("
    r"curl|wget|ssh|scp|sftp|rsync|nc|ncat|telnet|ftp|git\s+(clone|fetch|pull|push)|"
    r"pip3?\s+install|uv\s+(pip|add|sync|tool)|npm\s+(i|install|add)|npx|yarn|pnpm|"
    r"brew\s+install|cargo\s+install|gem\s+install|apt(-get)?\s+install|sudo"
    r")\b"
)
_ESCAPE = re.compile(r"(^|[\s=])(~|\$HOME|/(Users|home|etc|var|private|System|Library|Volumes)\b)")


def license_is_open(expr: str | None) -> bool:
    """True for the owner's own work or an open license.

    Same rule as ptk-core: ``A OR B`` needs one of them, ``A AND B`` both.
    """
    expr = (expr or "").strip().lstrip("(").rstrip(")")
    if not expr:
        return False

    def ok(i: str) -> bool:
        return i.strip().lstrip("(").rstrip(")") in OPEN_LICENSES

    return any(all(ok(i) for i in alt.split(" AND ")) for alt in expr.split(" OR "))


@dataclass
class Preflight:
    ok: bool
    reason: str = ""
    console: str | None = None
    engine: str | None = None
    # Why native work is allowed: "license", "permission" or None.
    basis: str | None = None


def _matches(name: str, pattern: str) -> bool:
    from fnmatch import fnmatch

    return fnmatch(name.lower(), pattern.lower())


def detect_console(game: Path, limit: int = 20000) -> str | None:
    """The console a package was built for, from file names only."""
    seen = 0
    for _root, dirs, files in os.walk(game):
        for name in [*dirs, *files]:
            for console, patterns in CONSOLE_MARKERS.items():
                if any(_matches(name, p) for p in patterns):
                    return console
        seen += len(files)
        if seen > limit:
            break
    return None


def catalog_status(engine: str | None) -> str | None:
    if not engine:
        return None
    data = Path(__file__).resolve().parents[1] / "ptk_engine" / "data" / "engines.json"
    try:
        entries = json.loads(data.read_text(encoding="utf-8"))["engines"]
    except (OSError, ValueError, KeyError):
        return None
    for e in entries:
        if e.get("id") == engine:
            return e.get("status")
    return None


def preflight(game: Path, engine: str | None, content_license: str | None,
              porting_permission: str | None = None) -> Preflight:
    """Decides whether the agent may start on this game."""
    if license_is_open(content_license):
        return Preflight(ok=True, engine=engine, basis="license")
    if porting_permission and porting_permission.strip():
        return Preflight(ok=True, engine=engine, basis="permission",
                         console=detect_console(game))
    console = detect_console(game)
    if console:
        return Preflight(
            ok=False,
            console=console,
            engine=engine,
            reason=(
                f"This looks like a {console} package. The Advanced agent does not work on "
                "console packages or dumps of commercial games. If this is your own game, set "
                f"the project's content license to {OWN_WORK} (or its open license); if the "
                "rights holder allowed you to port it, record that as the project's porting "
                "permission."
            ),
        )
    if catalog_status(engine) in NATIVE_STATUSES:
        return Preflight(
            ok=False,
            engine=engine,
            reason=(
                f"{engine} games keep their logic in native code. The agent only analyses "
                f"native code of your own or openly licensed games, or of games whose rights "
                f"holder allowed you to port them: set the project's content license to "
                f"{OWN_WORK} or the game's open license, or record the porting permission "
                "(Game page, or game.porting_permission in ptk.json)."
            ),
        )
    return Preflight(ok=True, engine=engine)


def _inside(path: Path, roots: list[Path]) -> bool:
    try:
        p = path.resolve()
    except OSError:
        return False
    return any(p == r or r in p.parents for r in roots)


@dataclass
class Rules:
    """Folders the agent may write to and read from."""

    session: Path
    read_roots: list[Path]

    @property
    def write_roots(self) -> list[Path]:
        return [self.session.resolve()]

    def all_read_roots(self) -> list[Path]:
        return [self.session.resolve(), *(r.resolve() for r in self.read_roots)]

    def _path_of(self, tool_input: dict) -> Path | None:
        raw = tool_input.get("file_path") or tool_input.get("notebook_path") or tool_input.get("path")
        if not raw:
            return None
        p = Path(raw).expanduser()
        return p if p.is_absolute() else self.session / p

    def check(self, tool: str, tool_input: dict) -> str | None:
        """A reason to refuse the call outright, or None."""
        if tool in WRITE_TOOLS:
            p = self._path_of(tool_input)
            if p is None or not _inside(p, self.write_roots):
                return f"{tool} is only allowed inside the session folder {self.session}"
        if tool in READ_TOOLS:
            p = self._path_of(tool_input)
            if p is not None and not _inside(p, self.all_read_roots()):
                return f"{tool} is only allowed inside the session folder and the toolkit's engine"
        return None

    def needs_owner(self, tool: str, tool_input: dict) -> str | None:
        """Why a call needs the owner's approval even in Auto mode, or None."""
        if tool == "Bash":
            cmd = str(tool_input.get("command", ""))
            if _NETWORK.search(cmd):
                return "reaches the network or installs software"
            if _ESCAPE.search(cmd) and not self._paths_stay_inside(cmd):
                return "touches files outside the session folder"
        if tool.startswith("mcp__") and not tool.startswith("mcp__ptk__"):
            return "uses an external tool"
        if tool in {"WebFetch", "WebSearch"}:
            return "reaches the network"
        return None

    def _paths_stay_inside(self, cmd: str) -> bool:
        try:
            words = shlex.split(cmd)
        except ValueError:
            return False
        roots = self.all_read_roots()
        for w in words:
            w = w.split("=", 1)[-1]
            if w.startswith(("/", "~", "$HOME")):
                p = Path(os.path.expandvars(os.path.expanduser(w)))
                if not _inside(p, roots):
                    return False
        return True
