---
name: renpy
description: Use for Ren'Py visual novels (game/ folder with .rpy/.rpyc/.rpa, renpy/ runtime). Covers runtime versions, archives and platform problems.
---

# Ren'Py

- **Layout:** `game/` holds scripts (`.rpy` source, `.rpyc` compiled) and archives (`.rpa`); `renpy/` and `lib/` are the runtime. The `renpy-export` plugin uses the runtime of the same version (from the game or the official SDK).
- **Version:** read `renpy/__init__.py` (`version_tuple`) or the plugin log. Mixing a runtime with `.rpyc` from another version breaks loading.
- **Only `.rpyc` present:** the game can still run on another platform with the same runtime version; do not try to decompile scripts.
- **`.rpa` archives** are a plain index plus data (optionally obfuscated with a simple XOR key in the header, which the runtime itself uses). Reading them is fine for diagnosis; do not repack them unless needed for a fix.
- **Common macOS/Linux failures:** case-sensitive paths in `.rpy` (`Grep -i` the file name), Windows-only Python modules in `game/python-packages`, a `lib/` that lacks the target (use the SDK runtime), file names with characters macOS normalises differently.
- **Verify:** run the macOS build's launcher with `--help`-style checks only if the owner approves; otherwise check the `.app` layout and that `game/` is inside.
