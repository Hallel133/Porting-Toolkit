---
name: rpgmaker
description: Use for RPG Maker games. MV/MZ are HTML5 (www/js, js/rmmz_*.js) and go through html5-export; XP/VX/VX Ace (Game.rgssad/rgss2a/rgss3a, Data/*.rxdata) go through rgss-export with mkxp-z.
---

# RPG Maker

## MV / MZ (HTML5)
- `js/plugins.js` lists plugins; a plugin that calls Node/NW.js APIs (`require('fs')`, `nw.Window`) breaks the web target. Find it, and either guard the call (`if (Utils.isNwjs())`) or disable the plugin in `plugins.js` if the game does not need it on that target.
- Encrypted assets (`.rpgmvp`, `.rpgmvo`, `.png_`, `.ogg_`) carry the engine's built-in obfuscation, and the engine decodes them itself at runtime with the key in `System.json`. Keep them as they are: the runtime handles them; do not write a decrypter.
- Case-sensitive paths are the main macOS/web failure: compare names in `data/*.json` and `img/`.

## XP / VX / VX Ace (RGSS)
- Runs with mkxp-z on macOS/Linux. The `rgss-export` plugin downloads it once.
- Failures are usually Win32API calls in `Scripts` (inside the archive or `Data/Scripts.rxdata`). mkxp-z documents replacements; list the calls and tell the owner which scripts use them.
- Encrypted `.rgss*a` archives are read by mkxp-z as the original engine does; do not extract them.
