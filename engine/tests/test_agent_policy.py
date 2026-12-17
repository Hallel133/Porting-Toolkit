import re
from pathlib import Path

from ptk_agent.policy import OPEN_LICENSES, Rules, license_is_open, preflight

ROOT = Path(__file__).resolve().parents[2]


def test_licenses_match_ptk_core():
    src = (ROOT / "crates/ptk-core/src/manifest.rs").read_text()
    block = src.split("REDISTRIBUTABLE_LICENSES: &[&str] = &[", 1)[1].split("];", 1)[0]
    rust = set(re.findall(r'"([^"]+)"', block)) | {"LicenseRef-Own-Work"}
    assert rust == OPEN_LICENSES


def test_license_expressions():
    assert license_is_open("MIT")
    assert license_is_open("LicenseRef-Own-Work")
    assert license_is_open("MIT OR proprietary")
    assert not license_is_open("MIT AND proprietary")
    assert not license_is_open("proprietary")
    assert not license_is_open(None)
    assert not license_is_open("  ")


def test_console_packages_are_refused(tmp_path):
    (tmp_path / "MicrosoftGame.Config").write_text("<Game/>")
    (tmp_path / "data.rpf").write_bytes(b"")
    r = preflight(tmp_path, None, None)
    assert not r.ok and r.console == "Xbox"
    assert "console" in r.reason
    assert preflight(tmp_path, None, "LicenseRef-Own-Work").ok


def test_native_engines_need_own_or_open_license(tmp_path):
    (tmp_path / "game.exe").write_bytes(b"MZ")
    r = preflight(tmp_path, "rage", None)
    assert not r.ok and "native code" in r.reason
    assert preflight(tmp_path, "rage", "MIT").ok
    assert preflight(tmp_path, "godot", None).ok


def test_rules_keep_writes_in_the_session(tmp_path):
    session = tmp_path / "s"
    (session / "game").mkdir(parents=True)
    engine = tmp_path / "engine"
    engine.mkdir()
    rules = Rules(session=session, read_roots=[engine])
    assert rules.check("Edit", {"file_path": str(session / "game/a.gd")}) is None
    assert rules.check("Write", {"file_path": "notes/x.py"}) is None  # relative: in session
    assert rules.check("Write", {"file_path": str(engine / "x.py")})
    assert rules.check("Write", {"file_path": str(session / "../escape.txt")})
    assert rules.check("Read", {"file_path": str(engine / "plugins/p.py")}) is None
    assert rules.check("Read", {"file_path": str(Path.home() / ".ssh/id_ed25519")})
    assert rules.check("Write", {}) is not None


def test_owner_approval_for_network_and_outside_paths(tmp_path):
    rules = Rules(session=tmp_path, read_roots=[])
    assert rules.needs_owner("Bash", {"command": "curl https://example.com"})
    assert rules.needs_owner("Bash", {"command": "cd game && pip install pillow"})
    assert rules.needs_owner("Bash", {"command": "rm -rf ~/Documents"})
    assert rules.needs_owner("Bash", {"command": f"ls {tmp_path}/game"}) is None
    assert rules.needs_owner("Bash", {"command": "python3 notes/conv.py game/a.bin"}) is None
    assert rules.needs_owner("WebFetch", {"url": "https://x"})
    assert rules.needs_owner("mcp__ptk__export", {"target": "macos"}) is None
    assert rules.needs_owner("mcp__other__x", {})


def test_rights_holder_permission_opens_native_work(tmp_path):
    (tmp_path / "Game.exe").write_bytes(b"MZ")
    assert not preflight(tmp_path, "unreal", None).ok
    r = preflight(tmp_path, "unreal", None, "Written permission from Studio X, 2026-12-17")
    assert r.ok and r.basis == "permission"
    assert not preflight(tmp_path, "unreal", None, "   ").ok
    assert preflight(tmp_path, "unreal", "MIT").basis == "license"
