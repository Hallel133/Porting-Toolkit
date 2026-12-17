---
name: godot
description: Use for Godot games (a .pck file or a .pck embedded in the executable, project.godot). Covers versions, export templates and common export failures.
---

# Godot

- **Layout:** the game data is a `.pck` (or embedded at the end of the executable). Its header holds the engine version; the `godot-export` plugin pairs it with the official export template of the same version.
- **Version mismatch** is the main failure: the template must match major.minor.patch. Read the version from the plugin log; if a template is missing, say which one.
- **PCK format 3 vs 4:** Godot 4.x up to 4.4 uses format 2/3, 4.5+ uses format 4 (the toolkit reads both). An unknown format version means a newer Godot: report it.
- **Encrypted PCK** (`PCK_DIR_ENCRYPTED` flag, or "encrypted" in the plugin log): stop; the toolkit does not work with encrypted packs.
- **GDExtension / C# (.NET) games:** native libraries (`.dll`, `.so`, `.dylib`) or .NET assemblies are platform-specific. A missing library for the target means the port needs the author's build for that platform; list the libraries and stop.
- **Platform code in scripts:** `OS.get_name() == "Windows"` branches, absolute `C:\` paths, `OS.execute` of `.exe`. These are in `.gd` source only when the export kept text scripts; compiled `.gdc` cannot be edited.
- **Verify:** the macOS `.app` starts and loads `Contents/Resources/*.pck`.
