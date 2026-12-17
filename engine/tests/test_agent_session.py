"""The agent session against a fake SDK client (no API calls)."""

import asyncio
import io
import json
import shutil

import pytest

sdk = pytest.importorskip("claude_agent_sdk")

from ptk_agent.protocol import Channel  # noqa: E402
from ptk_agent.session import Session  # noqa: E402

pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="needs git")


class FakeClient:
    """Replays a script; a step can be a message or a tool call to approve."""

    def __init__(self, session, script):
        self.session = session
        self.script = script
        self.prompts = []
        self.modes = []

    async def connect(self):
        pass

    async def disconnect(self):
        pass

    async def query(self, prompt):
        async for m in prompt:
            self.prompts.append(m)

    async def receive_response(self):
        for step in self.script.pop(0):
            if isinstance(step, tuple):
                tool, inp = step
                r = await self.session.can_use_tool(tool, inp, None)
                self.session.results.append((tool, r))
                if r.behavior == "allow" and tool == "Write":
                    from pathlib import Path

                    Path(inp["file_path"]).write_text(inp["content"])
            else:
                yield step

    async def set_permission_mode(self, mode):
        self.modes.append(mode)

    async def interrupt(self):
        pass


def result():
    return sdk.ResultMessage(subtype="success", duration_ms=1, duration_api_ms=1,
                             is_error=False, num_turns=1, session_id="sid-1",
                             total_cost_usd=0.01)


class Harness:
    def __init__(self, tmp_path, script):
        self.out = io.StringIO()
        self.session = Session(Channel(out=self.out), client_factory=self.factory,
                               build_options=lambda s: None)
        self.session.results = []
        self.script = script
        self.queue = asyncio.Queue()

    def factory(self, _options):
        self.client = FakeClient(self.session, self.script)
        return self.client

    def events(self):
        return [json.loads(line) for line in self.out.getvalue().splitlines()]

    def named(self, name):
        return [e for e in self.events() if e["event"] == name]

    async def wait_for(self, name, count=1):
        for _ in range(500):
            if len(self.named(name)) >= count:
                return self.named(name)[count - 1]
            await asyncio.sleep(0.01)
        raise AssertionError(f"no {name} event: {self.events()}")


@pytest.fixture
def game(tmp_path, monkeypatch):
    monkeypatch.setenv("PTK_HOME", str(tmp_path / "home"))
    g = tmp_path / "game"
    g.mkdir()
    (g / "main.lua").write_text("love.graphics.setColor(255, 0, 0)\n")
    return g


def run(coro):
    return asyncio.run(coro)


def test_manual_mode_asks_and_records_the_turn(tmp_path, game):
    async def scenario():
        h = Harness(tmp_path, [[
            sdk.AssistantMessage(content=[sdk.TextBlock("Fixing colours."),
                                          sdk.ToolUseBlock("t1", "Write", {})], model="m"),
            ("Write", {"file_path": "PLACEHOLDER", "content": "love.graphics.setColor(1, 0, 0)\n"}),
            result(),
        ]])
        task = asyncio.create_task(h.session.run(h.queue))
        h.queue.put_nowait({"cmd": "start", "game": str(game), "mode": "manual",
                            "project": str(tmp_path / "proj")})
        ready = await h.wait_for("ready")
        target = f"{ready['game']}/main.lua"
        h.script[0][1] = ("Write", {"file_path": target, "content": h.script[0][1][1]["content"]})
        h.queue.put_nowait({"cmd": "message", "text": "fix it", "attachments": []})
        req = await h.wait_for("permission_request")
        assert req["tool"] == "Write" and req["summary"] == "game/main.lua"
        h.queue.put_nowait({"cmd": "permission", "id": req["id"], "allow": True})
        done = await h.wait_for("turn_done")
        assert done["changed"] and done["cost_usd"] == 0.01
        assert [e["text"] for e in h.named("text")] == ["Fixing colours."]
        h.queue.put_nowait({"cmd": "undo_turn"})
        await h.wait_for("undone")
        assert "255" in (tmp_path / "proj").glob(".ptk/agent/*/game/main.lua").__next__().read_text()
        h.queue.put_nowait({"cmd": "stop"})
        await task
        assert h.named("stopped")

    run(scenario())


def test_auto_mode_allows_inside_and_refuses_outside(tmp_path, game):
    async def scenario():
        outside = tmp_path / "outside.txt"
        h = Harness(tmp_path, [[
            ("Bash", {"command": "ls game"}),
            ("Write", {"file_path": str(outside), "content": "x"}),
            ("Bash", {"command": "curl https://example.com"}),
            result(),
        ]])
        task = asyncio.create_task(h.session.run(h.queue))
        h.queue.put_nowait({"cmd": "start", "game": str(game), "mode": "auto"})
        await h.wait_for("ready")
        h.queue.put_nowait({"cmd": "message", "text": "go", "attachments": []})
        req = await h.wait_for("permission_request")
        assert "network" in req["reason"]
        h.queue.put_nowait({"cmd": "permission", "id": req["id"], "allow": False})
        await h.wait_for("turn_done")
        behaviors = [(t, r.behavior) for t, r in h.session.results]
        assert behaviors == [("Bash", "allow"), ("Write", "deny"), ("Bash", "deny")]
        assert not outside.exists()
        h.queue.put_nowait({"cmd": "stop"})
        await task

    run(scenario())


def test_plan_mode_switches_on_approval(tmp_path, game):
    async def scenario():
        h = Harness(tmp_path, [[("ExitPlanMode", {"plan": "1. Fix colours"}), result()]])
        task = asyncio.create_task(h.session.run(h.queue))
        h.queue.put_nowait({"cmd": "start", "game": str(game), "mode": "plan"})
        await h.wait_for("ready")
        h.queue.put_nowait({"cmd": "message", "text": "plan it", "attachments": []})
        plan = await h.wait_for("plan")
        assert plan["markdown"] == "1. Fix colours"
        h.queue.put_nowait({"cmd": "permission", "id": plan["id"], "allow": True, "mode": "auto"})
        await h.wait_for("turn_done")
        (_tool, r), = h.session.results
        assert r.behavior == "allow" and r.updated_permissions[0].mode == "acceptEdits"
        assert h.session.mode == "auto" and h.named("mode")[-1]["mode"] == "auto"
        h.queue.put_nowait({"cmd": "set_mode", "mode": "manual"})
        await h.wait_for("mode", 2)
        assert h.client.modes == ["default"]
        h.queue.put_nowait({"cmd": "stop"})
        await task

    run(scenario())


def test_attachments_and_refusal(tmp_path, game):
    async def scenario():
        h = Harness(tmp_path, [[result()]])
        task = asyncio.create_task(h.session.run(h.queue))
        h.queue.put_nowait({"cmd": "start", "game": str(game), "mode": "manual"})
        await h.wait_for("ready")
        shot = tmp_path / "error.png"
        shot.write_bytes(b"\x89PNG\r\n\x1a\n")
        h.queue.put_nowait({"cmd": "message", "text": "see screenshot",
                            "attachments": [str(shot)]})
        await h.wait_for("turn_done")
        content = h.client.prompts[0]["message"]["content"]
        assert content[0]["type"] == "image"
        assert "uploads/error.png" in content[-1]["text"]
        h.queue.put_nowait({"cmd": "stop"})
        await task

        xbox = tmp_path / "xbox"
        xbox.mkdir()
        (xbox / "MicrosoftGame.Config").write_text("<Game/>")
        h2 = Harness(tmp_path, [])
        task = asyncio.create_task(h2.session.run(h2.queue))
        h2.queue.put_nowait({"cmd": "start", "game": str(xbox), "mode": "auto"})
        refused = await h2.wait_for("refused")
        assert "console" in refused["reason"]
        h2.queue.put_nowait({"cmd": "message", "text": "x"})
        err = await h2.wait_for("error")
        assert "start" in err["message"]
        h2.queue.put_nowait({"cmd": "stop"})
        await task

    run(scenario())


def test_hook_denies_outside_writes(tmp_path, game):
    async def scenario():
        h = Harness(tmp_path, [])
        task = asyncio.create_task(h.session.run(h.queue))
        h.queue.put_nowait({"cmd": "start", "game": str(game), "mode": "auto"})
        await h.wait_for("ready")
        out = await h.session.pre_tool_use(
            {"tool_name": "Edit", "tool_input": {"file_path": "/etc/hosts"}}, "t", None)
        assert out["hookSpecificOutput"]["permissionDecision"] == "deny"
        ok = await h.session.pre_tool_use(
            {"tool_name": "Edit", "tool_input": {"file_path": "game/main.lua"}}, "t", None)
        assert ok == {}
        h.queue.put_nowait({"cmd": "stop"})
        await task

    run(scenario())


def test_real_options_build(tmp_path, game):
    """default_options builds a valid ClaudeAgentOptions (no connection)."""
    from ptk_agent.session import default_options
    from ptk_agent.workspace import Workspace

    s = Session(Channel(out=io.StringIO()))
    s.ws = Workspace.create(game, None, base=tmp_path / "s")
    from ptk_agent.policy import Rules
    from ptk_agent.tools import engine_dir

    s.rules = Rules(session=s.ws.root, read_roots=[engine_dir()])
    s.mode = "plan"
    opts = default_options(s)
    assert opts.permission_mode == "plan"
    assert opts.cwd == str(s.ws.root)
    assert "ptk" in opts.mcp_servers
    assert opts.setting_sources == ["project"]
    assert "No porting permission" in opts.system_prompt["append"]
    s.porting_permission = "Written permission from Studio X"
    assert "Studio X" in default_options(s).system_prompt["append"]
