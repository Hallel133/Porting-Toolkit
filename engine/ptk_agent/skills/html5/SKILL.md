---
name: html5
description: Use for HTML5 games (index.html with JS; Construct, GDevelop, Phaser, Twine, NW.js and Electron builds). Covers web, WebKit wrapper and NW.js targets.
---

# HTML5, NW.js and Electron

- **Find the entry:** `index.html`, or `package.json` (`main`) for NW.js/Electron. Electron apps keep the game in `resources/app.asar` (a plain archive: header with a JSON index, then files) or `resources/app/`.
- **Node APIs on the web target:** `require(...)`, `process`, `nw.*`, `electron.*`. Guard them or replace them with browser equivalents (e.g. save files -> `localStorage`).
- **File URLs and CORS:** loading JSON/audio with `fetch` from `file://` fails in browsers; the web target must be served (the plugin output is a folder for a web server). The WebKit macOS wrapper serves files itself.
- **Audio formats:** Safari/WebKit does not play `.ogg` in older versions; the plugin's asset options can convert to `.m4a`; check the game references the converted names.
- **Case sensitivity** of asset paths, again.
- **Verify:** open the exported `index.html` through a local server only if the owner approves running it; otherwise check the files the HTML references exist.
