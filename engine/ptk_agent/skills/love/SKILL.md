---
name: love
description: Use for LÖVE (Love2D) games (a .love zip, or a fused .exe with a zip appended, main.lua/conf.lua). Covers version and native-library problems.
---

# LÖVE

- **Layout:** the game is a zip (`.love`) with `main.lua` and `conf.lua`; in a fused Windows build it is appended to `love.exe` (find the zip's end-of-central-directory record).
- **Version:** `conf.lua` sets `t.version`; the plugin ships LÖVE 11.5. Games for 0.10 or older use removed APIs (`love.graphics.setColor` with 0-255 values, `love.filesystem.exists`). List the calls; fix them in the copy if the owner wants (11.x uses 0-1 colours).
- **Native modules:** `require` of `.dll`/`.so` (luasteam, https) is platform-specific; the target needs its own build of that library.
- **Case-sensitive** `require` and asset paths.
- **Verify:** the Mac app contains `Contents/Resources/game.love` and `main.lua` is at the zip root.
