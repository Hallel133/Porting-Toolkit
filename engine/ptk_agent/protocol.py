"""The line protocol between ptk (GUI or CLI) and the agent process.

One JSON object per line. Unlike the engine's JSON-RPC, both sides speak
whenever they need to: the agent streams events while a turn runs and asks
for approvals; ptk sends messages, approvals and controls at any time.

ptk -> agent (``cmd``):
    start      {game, project?, session?, mode, model?, budget_usd?, content_license?, engine?}
    message    {text, attachments: [path]}
    permission {id, allow, always?, mode?, reason?}
    set_mode   {mode}                 auto | manual | plan
    set_model  {model}
    interrupt  {}
    undo_turn  {}
    save_patch {name?}
    save_skill {name, description}
    changes    {}
    stop       {}

agent -> ptk (``event``):
    ready        {session, root, game, mode, model, skills, untracked_big}
    refused      {reason}
    text_delta   {text}
    text         {text}               a finished assistant text block
    thinking     {text}
    tool_use     {id, name, summary}
    tool_result  {id, is_error, preview}
    permission_request {id, tool, summary, preview, reason}
    plan         {id, markdown}
    turn_done    {cost_usd, turns, is_error, subtype, changed}
    mode         {mode}
    undone       {what}
    patch_saved  {path, files, binary_skipped}
    skill_saved  {path}
    changes      {files, diff}
    attached     {path, size, image}
    error        {message}
    stopped      {}
"""

from __future__ import annotations

import asyncio
import json
import sys
import threading
from typing import Any, BinaryIO, TextIO

PROTOCOL_VERSION = 1
MODES = ("auto", "manual", "plan")


class Channel:
    """Writes events to the real stdout; reads commands from stdin."""

    def __init__(self, out: TextIO | None = None, inp: BinaryIO | None = None):
        self._out = out or sys.__stdout__
        self._inp = inp or sys.stdin.buffer
        self._lock = threading.Lock()

    def emit(self, event: str, **fields: Any) -> None:
        line = json.dumps({"event": event, **fields}, ensure_ascii=False, default=str)
        with self._lock:
            self._out.write(line + "\n")
            self._out.flush()

    def commands(self, loop: asyncio.AbstractEventLoop) -> asyncio.Queue:
        """A queue fed from stdin by a thread; ``None`` marks end of input."""
        queue: asyncio.Queue = asyncio.Queue()

        def reader() -> None:
            for raw in self._inp:
                raw = raw.strip()
                if not raw:
                    continue
                try:
                    msg = json.loads(raw)
                except ValueError as e:
                    self.emit("error", message=f"bad command line: {e}")
                    continue
                if not isinstance(msg, dict) or not isinstance(msg.get("cmd"), str):
                    self.emit("error", message="a command needs a 'cmd' field")
                    continue
                loop.call_soon_threadsafe(queue.put_nowait, msg)
            loop.call_soon_threadsafe(queue.put_nowait, None)

        threading.Thread(target=reader, name="ptk-agent-stdin", daemon=True).start()
        return queue
