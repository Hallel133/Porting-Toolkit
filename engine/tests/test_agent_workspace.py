import shutil

import pytest

from ptk_agent import workspace as wsmod
from ptk_agent.workspace import Workspace

pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="needs git")


@pytest.fixture
def game(tmp_path):
    g = tmp_path / "MyGame"
    (g / "scripts").mkdir(parents=True)
    (g / "scripts/main.gd").write_text("print('hi')\n")
    (g / "data.pck").write_bytes(b"GDPC" + bytes(64))
    return g


@pytest.fixture(autouse=True)
def home(tmp_path, monkeypatch):
    monkeypatch.setenv("PTK_HOME", str(tmp_path / "home"))


def test_copy_undo_and_patch(tmp_path, game):
    project = tmp_path / "proj"
    project.mkdir()
    ws = Workspace.create(game, project)
    assert ws.root.parent == project / ".ptk" / "agent"
    assert (ws.game / "scripts/main.gd").read_text() == "print('hi')\n"
    assert (ws.root / ".claude/skills/diagnose-export/SKILL.md").is_file()
    assert ws.has_git

    (ws.game / "scripts/main.gd").write_text("print('fixed')\n")
    (ws.game / "data.pck").write_bytes(b"GDPC" + bytes(65))
    assert ws.commit_turn("fix the script")
    assert not ws.commit_turn("nothing")
    files = {f["path"]: f for f in ws.changed_files()}
    assert files["data.pck"]["binary"] and not files["scripts/main.gd"]["binary"]

    r = ws.export_patch()
    patch = (project / "patches" / f"agent-{ws.id}.patch").read_text()
    assert "print('fixed')" in patch and "data.pck" not in patch
    assert r["binary_skipped"] == ["data.pck"]

    assert ws.undo_turn().startswith("Turn 1")
    assert (ws.game / "scripts/main.gd").read_text() == "print('hi')\n"
    with pytest.raises(RuntimeError):
        ws.undo_turn()
    # The original was never written.
    assert (game / "scripts/main.gd").read_text() == "print('hi')\n"

    again = Workspace.open(ws.root)
    assert again.source == game.resolve() and again.project == project


def test_big_files_stay_out_of_git(tmp_path, game, monkeypatch):
    monkeypatch.setattr(wsmod, "BIG_FILE", 30)
    ws = Workspace.create(game, None, base=tmp_path / "sessions")
    assert "data.pck" in ws.untracked_big
    assert "scripts/main.gd" not in ws.untracked_big


def test_uploads(tmp_path, game):
    ws = Workspace.create(game, None, base=tmp_path / "sessions")
    log = tmp_path / "error.log"
    log.write_text("boom")
    png = tmp_path / "shot.png"
    png.write_bytes(b"\x89PNG\r\n\x1a\n")
    a = ws.add_upload(log)
    b = ws.add_upload(log)
    c = ws.add_upload(png)
    assert a["path"] == "uploads/error.log" and b["path"] == "uploads/error-1.log"
    assert a["image"] is None and c["image"] == "image/png"
    with pytest.raises(FileNotFoundError):
        ws.add_upload(tmp_path / "missing")


def test_user_skills_are_installed(tmp_path, game):
    skill = wsmod.user_skills_dir() / "my-fix"
    skill.mkdir(parents=True)
    (skill / "SKILL.md").write_text("---\nname: my-fix\ndescription: x\n---\n")
    ws = Workspace.create(game, None, base=tmp_path / "sessions")
    assert (ws.root / ".claude/skills/my-fix/SKILL.md").is_file()
