---
name: diagnose-export
description: Use when a Porting Toolkit export or import fails, produces a build that does not start, or the owner reports an error. Reproduce, find the root cause, fix the game copy, export again.
---

# Diagnose a failed export

1. **Reproduce.** Run `mcp__ptk__export` with `check: true` for the target, then a real export. Keep the full log; never guess from the last line.
2. **Locate the stage.** The plugin log names its steps (find runtime, read data, convert assets, assemble, sign). Note the first step that failed, not the last error printed.
3. **Read the plugin.** Open the plugin's source under the engine folder (`plugins/<id>/`) at the function that failed. Understand what input it expected.
4. **Compare with the game copy.** Find the file in `game/` that broke the expectation: version mismatch, unusual layout, a case-sensitive path, a script calling a platform-only API, an unsupported asset format.
5. **Pick the smallest fix:**
   - wrong or missing setting: pass it with `settings: ["KEY=VALUE"]`;
   - a script or config problem: edit the file in `game/`;
   - an asset the plugin cannot convert: write a converter in `notes/` (see `format-analysis`), write its output into `game/`;
   - a bug in the plugin itself: describe it with the exact input and line, and suggest a patch for the plugin (do not edit the engine folder).
6. **Export again** and check the result starts (for macOS: the `.app` exists, `Contents/MacOS` binary is executable, the data file is inside). Repeat from step 2 if not.
7. **Report:** root cause in one sentence, each change in one line, what was verified, what was not.

Case-sensitivity is the most common macOS/Linux break for games made on Windows: a script loads `Images/Title.png` while the file is `images/title.png`. Search with `Grep -i` and fix the references or the names.
