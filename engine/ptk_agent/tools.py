"""Porting Toolkit's own operations, offered to the agent as MCP tools.

They run the ``ptk`` CLI on the session's game copy, so the agent uses the
same scan and export code the owner does, and its exports go into the
session folder (``build/``), never into the project's own builds.
"""

from __future__ import annotations

import asyncio
import os
import shutil
import subprocess
from pathlib import Path
from typing import Any

from .workspace import Workspace

OUTPUT_LIMIT = 60_000
EXPORT_TIMEOUT = 45 * 60


def ptk_cli() -> str | None:
    return os.environ.get("PTK_CLI") or shutil.which("ptk")


def scan_cmd(ws: Workspace) -> list[str]:
    return ["scan", str(ws.game), "--json"]


def export_cmd(ws: Workspace, target: str, check: bool = False, plugin: str | None = None,
               settings: list[str] | None = None) -> list[str]:
    if not ws.project:
        raise RuntimeError("exports need a project; start the session from a project")
    cmd = ["export", "-p", str(ws.project), "--game", str(ws.game), "-t", target,
           "-o", str(ws.root / "build"), "--json"]
    if check:
        cmd.append("--check")
    if plugin:
        cmd += ["--plugin", plugin]
    for s in settings or []:
        cmd += ["--set", s]
    return cmd


def verify_cmd(ws: Workspace) -> list[str]:
    if not ws.project:
        raise RuntimeError("verify needs a project")
    return ["verify", str(ws.game), "-p", str(ws.project), "--json"]


def run_ptk(args: list[str], timeout: float = EXPORT_TIMEOUT) -> dict[str, Any]:
    cli = ptk_cli()
    if not cli:
        return {"ok": False, "output": "The ptk CLI was not found (set PTK_CLI)."}
    try:
        r = subprocess.run([cli, *args], capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return {"ok": False, "output": f"ptk {args[0]} timed out after {int(timeout)} s"}
    out = (r.stdout or "") + ("\n--- stderr ---\n" + r.stderr if r.stderr.strip() else "")
    if len(out) > OUTPUT_LIMIT:
        out = out[:OUTPUT_LIMIT // 2] + "\n[... output cut ...]\n" + out[-OUTPUT_LIMIT // 2:]
    return {"ok": r.returncode == 0, "output": f"exit code {r.returncode}\n{out}"}


def _text(result: dict[str, Any]) -> dict[str, Any]:
    return {
        "content": [{"type": "text", "text": result["output"]}],
        "is_error": not result["ok"],
    }


def build_server(ws: Workspace):
    """The in-process MCP server ``ptk`` (tools ``mcp__ptk__*``)."""
    from claude_agent_sdk import create_sdk_mcp_server, tool

    @tool("scan", "Detect the engine, platforms and contents of the game copy (file names and "
          "headers only).", {})
    async def scan(_args: dict[str, Any]) -> dict[str, Any]:
        return _text(await asyncio.to_thread(run_ptk, scan_cmd(ws), 600))

    @tool(
        "export",
        "Run Porting Toolkit's export plugin on the game copy for a target (e.g. macos, web, "
        "linux). Results go to build/<target> in the session folder. With check=true it only "
        "reports what would stop the export. Returns the plugin's full log.",
        {
            "type": "object",
            "properties": {
                "target": {"type": "string"},
                "check": {"type": "boolean"},
                "plugin": {"type": "string", "description": "Force a plugin id"},
                "settings": {"type": "array", "items": {"type": "string"},
                             "description": "Plugin settings as KEY=VALUE"},
            },
            "required": ["target"],
        },
    )
    async def export(args: dict[str, Any]) -> dict[str, Any]:
        try:
            cmd = export_cmd(ws, args["target"], bool(args.get("check")), args.get("plugin"),
                             args.get("settings"))
        except RuntimeError as e:
            return _text({"ok": False, "output": str(e)})
        return _text(await asyncio.to_thread(run_ptk, cmd))

    @tool("verify", "Check the game copy against the project's recorded SHA-256 hashes "
          "(shows which original files the session changed).", {})
    async def verify(_args: dict[str, Any]) -> dict[str, Any]:
        try:
            cmd = verify_cmd(ws)
        except RuntimeError as e:
            return _text({"ok": False, "output": str(e)})
        return _text(await asyncio.to_thread(run_ptk, cmd, 1800))

    return create_sdk_mcp_server(name="ptk", version="1.0.0", tools=[scan, export, verify])


TOOL_NAMES = ["mcp__ptk__scan", "mcp__ptk__export", "mcp__ptk__verify"]


def engine_dir() -> Path:
    """The toolkit's engine source (plugins the agent may read)."""
    return Path(__file__).resolve().parents[1]
