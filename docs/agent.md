# Advanced mode: the Claude agent

Advanced mode adds a Claude agent that works with you when a plugin is not
enough: an export that fails, a format no plugin reads, a script that breaks
on another platform. It reads the plugin's log, finds the cause, fixes the
game copy, exports again and repeats until the export passes or it can say
exactly what blocks it.

It is in the app (the **Advanced** tab of an open project) and in the
terminal (`ptk agent`).

## Setup

1. `ptk doctor --agent` (or **Install agent components** in the app) installs
   the Claude Agent SDK into Porting Toolkit's own Python environment. The
   engine itself still needs only the standard library.
2. An Anthropic API key: paste it in **Settings → Advanced** (on macOS it is
   kept in your login Keychain, never in a file), or set `ANTHROPIC_API_KEY`.
   Use is billed to your Anthropic account. Set a budget per session to cap
   it.

## Modes

| Mode | What the agent may do without asking |
|---|---|
| **Auto** | Edit files and run commands inside the session folder. Network access, installs and anything outside the session still ask. |
| **Manual** | Nothing: every edit and command shows a preview (a diff for edits) and waits for Allow / Always allow / Deny. |
| **Plan** | Read and diagnose only. It ends with a plan; approve it into Auto or Manual, or say what to change. |

Switch modes at any time, even during a session.

## Where it works

```
<project>/.ptk/agent/<session>/
    game/      a copy of your game (an APFS clone on macOS: almost no space)
    uploads/   files you attach (logs, screenshots, tools)
    notes/     the agent's converters and notes
    build/     its exports
    .claude/skills/
```

- Your original game folder is never written.
- Every turn is committed to a git repository inside `game/`, so **Undo turn**
  drops the last turn. Files over 16 MiB are left out of git; changes to them
  cannot be undone.
- The agent may read the session folder and Porting Toolkit's engine and
  plugins, nothing else. Writes outside the session folder are refused in
  every mode.
- Attach files with the paperclip, by dropping them on the window, or with
  `/attach PATH` in the terminal. Images are also shown to the agent.

## Skills

Built in (`engine/ptk_agent/skills/`): `diagnose-export`, `format-analysis`
and one per engine (`godot`, `renpy`, `rpgmaker`, `html5`, `love`,
`unity-mono`). **Save as skill** asks the agent to write down what worked,
without game-specific paths or content, into
`<data>/agent-skills/<name>/SKILL.md`; every later session loads it.

## Results

- **Save as patch** writes the text changes (scripts, configs, data files the
  agent edited) as a unified diff to `<project>/patches/`. Binary files are
  never put in a patch, and `ptk pack` keeps refusing game files.
- The exported builds are in the session's `build/` folder.

## Limits

The agent will not decrypt, crack or bypass DRM, encryption, signatures or
license checks; keys (such as a pak encryption key) come from the rights
holder, never from the binary. Console packages and native-code engines
(Unreal, RAGE, Source…) are only worked on when the project says one of:

- the game is your own work (`game.content_license` = `LicenseRef-Own-Work`)
  or openly licensed;
- the rights holder gave you permission to port it: write who, when and
  what in **Porting permission** on the Game page
  (`game.porting_permission` in `ptk.json`).

Permission to port is not permission to redistribute: `ptk pack` still
refuses the game's files. See [legal.md](legal.md).

## Protocol

`ptk` starts `python -m ptk_agent` and talks to it in JSON lines in both
directions; see `engine/ptk_agent/protocol.py` and
`crates/ptk-core/src/agent.rs`.
