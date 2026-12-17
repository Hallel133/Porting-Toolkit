"""``python -m ptk_agent``: serve the agent protocol on stdin/stdout."""

from __future__ import annotations

import asyncio
import sys

from .protocol import PROTOCOL_VERSION, Channel


async def _serve() -> None:
    channel = Channel()
    # stdout carries only protocol lines; stray prints go to stderr.
    sys.stdout = sys.stderr
    try:
        import claude_agent_sdk  # noqa: F401
    except ImportError:
        channel.emit("error", message=(
            "claude-agent-sdk is not installed. Run `ptk doctor --agent` "
            "(or `uv sync --extra agent` in engine/)."), fatal=True)
        return
    from .session import Session

    channel.emit("hello", protocol=PROTOCOL_VERSION)
    session = Session(channel)
    await session.run(channel.commands(asyncio.get_running_loop()))


def main() -> None:
    asyncio.run(_serve())


if __name__ == "__main__":
    main()
