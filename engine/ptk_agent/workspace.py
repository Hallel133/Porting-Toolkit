"""The session folder the agent works in.

```
<project>/.ptk/agent/<session>/
    game/            a copy of the game (APFS clone on macOS, so almost free)
    uploads/         files the owner attached to the conversation
    notes/           the agent's scratch files and converters
    .claude/skills/  the built-in skills plus the owner's saved ones
    session.json     where the copy came from, the SDK session id
```

The original game folder is never written. Every turn ends with a commit in
a git repository inside ``game/``, so "Undo turn" is a reset. Files larger
than ``BIG_FILE`` are left out of git (hashing a multi-gigabyte archive into
a repository would double the disk use); edits to them cannot be undone.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import time
import uuid
from dataclasses import dataclass, field
from pathlib import Path

BIG_FILE = 16 * 1024 * 1024
BUILTIN_SKILLS = Path(__file__).resolve().parent / "skills"
GIT_ID = ["-c", "user.name=Porting Toolkit agent", "-c", "user.email=agent@porting-toolkit.invalid"]
IMAGE_TYPES = {".png": "image/png", ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".gif": "image/gif", ".webp": "image/webp"}
MAX_IMAGE = 5 * 1024 * 1024


def data_dir() -> Path:
    """Porting Toolkit's data folder (mirrors ptk-core `paths::data_dir`)."""
    if home := os.environ.get("PTK_HOME"):
        return Path(home)
    if sys.platform == "darwin":
        return Path.home() / "Library" / "Application Support" / "PortingToolkit"
    if os.name == "nt":
        return Path(os.environ.get("APPDATA", Path.home())) / "PortingToolkit"
    return Path(os.environ.get("XDG_DATA_HOME", Path.home() / ".local" / "share")) / "porting-toolkit"


def user_skills_dir() -> Path:
    return data_dir() / "agent-skills"


def _git(repo: Path, *args: str, check: bool = True) -> subprocess.CompletedProcess:
    return subprocess.run(
        ["git", *GIT_ID, *args], cwd=repo, capture_output=True, text=True, check=check
    )


def clone_tree(src: Path, dst: Path) -> None:
    """Copies a folder, as an APFS clone when the volume allows it."""
    if sys.platform == "darwin" and shutil.which("cp"):
        r = subprocess.run(["cp", "-cR", str(src), str(dst)], capture_output=True, text=True)
        if r.returncode == 0:
            return
        shutil.rmtree(dst, ignore_errors=True)
    shutil.copytree(src, dst, symlinks=True)


@dataclass
class Workspace:
    root: Path
    source: Path
    project: Path | None = None
    sdk_session: str | None = None
    turns: int = 0
    has_git: bool = False
    untracked_big: list[str] = field(default_factory=list)

    @property
    def game(self) -> Path:
        return self.root / "game"

    @property
    def uploads(self) -> Path:
        return self.root / "uploads"

    @property
    def id(self) -> str:
        return self.root.name

    # creation ------------------------------------------------------------
    @classmethod
    def create(cls, source: Path, project: Path | None, base: Path | None = None) -> Workspace:
        source = source.resolve()
        if not source.is_dir():
            raise FileNotFoundError(f"{source} is not a folder")
        if base is None:
            base = (project / ".ptk" / "agent") if project else data_dir() / "agent-sessions"
        sid = time.strftime("%Y%m%d-%H%M%S-") + uuid.uuid4().hex[:6]
        root = base / sid
        root.mkdir(parents=True)
        ws = cls(root=root, source=source, project=project)
        clone_tree(source, ws.game)
        for d in ("uploads", "notes"):
            (root / d).mkdir()
        ws.install_skills()
        ws.init_git()
        ws.save()
        return ws

    @classmethod
    def open(cls, root: Path) -> Workspace:
        meta = json.loads((root / "session.json").read_text(encoding="utf-8"))
        return cls(
            root=root,
            source=Path(meta["source"]),
            project=Path(meta["project"]) if meta.get("project") else None,
            sdk_session=meta.get("sdk_session"),
            turns=meta.get("turns", 0),
            has_git=meta.get("has_git", False),
            untracked_big=meta.get("untracked_big", []),
        )

    def save(self) -> None:
        meta = {
            "source": str(self.source),
            "project": str(self.project) if self.project else None,
            "sdk_session": self.sdk_session,
            "turns": self.turns,
            "has_git": self.has_git,
            "untracked_big": self.untracked_big,
        }
        (self.root / "session.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")

    def install_skills(self) -> None:
        dest = self.root / ".claude" / "skills"
        dest.mkdir(parents=True, exist_ok=True)
        for src in (BUILTIN_SKILLS, user_skills_dir()):
            if not src.is_dir():
                continue
            for skill in sorted(src.iterdir()):
                if (skill / "SKILL.md").is_file() and not (dest / skill.name).exists():
                    shutil.copytree(skill, dest / skill.name)

    # undo ------------------------------------------------------------------
    def init_git(self) -> None:
        if not shutil.which("git"):
            return
        big = []
        for dirpath, _dirs, files in os.walk(self.game):
            if ".git" in Path(dirpath).parts:
                continue
            for f in files:
                p = Path(dirpath) / f
                try:
                    if p.stat().st_size > BIG_FILE:
                        big.append(p.relative_to(self.game).as_posix())
                except OSError:
                    continue
        if (self.game / ".git").exists():
            # The game folder is itself a repository: keep its history apart.
            return
        _git(self.game, "init", "-q")
        exclude = self.game / ".git" / "info" / "exclude"
        exclude.parent.mkdir(parents=True, exist_ok=True)
        exclude.write_text("".join(f"/{b}\n" for b in big), encoding="utf-8")
        _git(self.game, "add", "-A")
        _git(self.game, "commit", "-q", "--allow-empty", "-m", "Original copy")
        _git(self.game, "tag", "ptk-original")
        self.has_git = True
        self.untracked_big = big

    def commit_turn(self, summary: str) -> bool:
        """Records the turn; False if nothing changed."""
        if not self.has_git:
            return False
        _git(self.game, "add", "-A")
        if _git(self.game, "diff", "--cached", "--quiet", check=False).returncode == 0:
            return False
        self.turns += 1
        _git(self.game, "commit", "-q", "-m", f"Turn {self.turns}: {summary[:72]}")
        self.save()
        return True

    def undo_turn(self) -> str:
        """Drops the last recorded turn's changes; returns what was undone."""
        if not self.has_git:
            raise RuntimeError("undo needs git, which was not found when the session started")
        head = _git(self.game, "rev-parse", "HEAD").stdout.strip()
        original = _git(self.game, "rev-parse", "ptk-original").stdout.strip()
        dirty = _git(self.game, "status", "--porcelain").stdout.strip()
        if dirty:
            _git(self.game, "reset", "-q", "--hard", "HEAD")
            _git(self.game, "clean", "-qfd")
            return "uncommitted changes"
        if head == original:
            raise RuntimeError("nothing to undo: the copy is unchanged")
        subject = _git(self.game, "log", "-1", "--format=%s").stdout.strip()
        _git(self.game, "reset", "-q", "--hard", "HEAD~1")
        _git(self.game, "clean", "-qfd")
        return subject

    def changed_files(self) -> list[dict]:
        """Files that differ from the original copy."""
        if not self.has_git:
            return []
        _git(self.game, "add", "-A")
        out = _git(self.game, "diff", "--cached", "--numstat", "ptk-original", "--").stdout
        files = []
        for line in out.splitlines():
            added, removed, path = line.split("\t", 2)
            files.append({
                "path": path,
                "binary": added == "-",
                "added": 0 if added == "-" else int(added),
                "removed": 0 if removed == "-" else int(removed),
            })
        return files

    def last_turn_diff(self, limit: int = 200_000) -> str:
        if not self.has_git:
            return ""
        text = _git(self.game, "diff", "HEAD~1", "HEAD", "--", check=False).stdout
        return text[:limit]

    # results -----------------------------------------------------------
    def export_patch(self, name: str | None = None) -> dict:
        """Writes the text changes as a patch into ``<project>/patches``.

        Binary files are left out (a patch must not carry game content);
        they are listed so the owner knows what the patch does not cover.
        """
        if not self.has_git:
            raise RuntimeError("patches need git")
        if not self.project:
            raise RuntimeError("the session has no project to save the patch into")
        files = self.changed_files()
        text_paths = [f["path"] for f in files if not f["binary"]]
        binary = [f["path"] for f in files if f["binary"]]
        if not text_paths:
            raise RuntimeError("no text changes to save")
        diff = _git(self.game, "diff", "--cached", "ptk-original", "--", *text_paths).stdout
        out_dir = self.project / "patches"
        out_dir.mkdir(parents=True, exist_ok=True)
        out = out_dir / f"{name or 'agent-' + self.id}.patch"
        out.write_text(diff, encoding="utf-8")
        return {"path": str(out), "files": text_paths, "binary_skipped": binary}

    def add_upload(self, src: Path) -> dict:
        """Copies an attached file into ``uploads/``."""
        src = src.expanduser().resolve()
        if not src.is_file():
            raise FileNotFoundError(f"{src} is not a file")
        dest = self.uploads / src.name
        n = 1
        while dest.exists():
            dest = self.uploads / f"{src.stem}-{n}{src.suffix}"
            n += 1
        shutil.copy2(src, dest)
        media = IMAGE_TYPES.get(dest.suffix.lower())
        return {
            "path": dest.relative_to(self.root).as_posix(),
            "abs": str(dest),
            "size": dest.stat().st_size,
            "image": media if media and dest.stat().st_size <= MAX_IMAGE else None,
        }
