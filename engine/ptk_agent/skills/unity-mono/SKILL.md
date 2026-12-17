---
name: unity-mono
description: Use for Unity games built with the Mono backend (Managed/*.dll, Data folder, globalgamemanagers). Not for IL2CPP builds (GameAssembly.dll), which need source.
---

# Unity (Mono)

- **Check the backend first:** `<Game>_Data/Managed/Assembly-CSharp.dll` means Mono (portable); `GameAssembly.dll` plus `il2cpp_data` means IL2CPP: native code, which needs the author's own build for the target. Say so and stop.
- **Version:** from `globalgamemanagers` or the player's file version; the `unity-export` plugin needs the player of exactly that version.
- **Native plugins:** `<Game>_Data/Plugins/` (`.dll`, `.bundle`, `.so`) must exist for the target. List missing ones (Steamworks, FMOD, platform SDKs); a game that cannot run without them needs the author's build.
- **Shaders:** builds contain shaders only for the graphics APIs chosen at build time. A Windows build without Metal shaders will render pink or crash on macOS; the plugin warns about it. This cannot be fixed by editing files.
- **Do not decompile** `Assembly-CSharp.dll` of a game that is not the owner's own or openly licensed.
