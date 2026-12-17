---
name: format-analysis
description: Use when a game file has a format no plugin reads (a custom archive, table, save or asset container) and the export needs its contents converted. Not for encrypted or protected data.
---

# Analyse an unknown file format

**Stop first if the data is protected.** High, uniform entropy across the whole file with no structure, a header naming a cipher, or a separate key file means encryption. Say so, and stop working on that file. Compression (zlib, lz4, zstd, deflate) is fine to decode.

1. **Look without changing:** `xxd -l 256 file`, `file`, and size. Note magic bytes, version fields, little/big endianness (try reading counts both ways; the plausible one wins).
2. **Entropy by block:** a short Python script in `notes/` that prints Shannon entropy per 4 KiB. Text and tables are low; compressed or encrypted data is near 8 bits/byte. A low-entropy header followed by high-entropy blocks with `78 9c` / `28 b5 2f fd` / `04 22 4d 18` at their start is zlib / zstd / lz4.
3. **Find the table of contents:** look for a count followed by fixed-size records whose offsets increase and stay below the file size; names are often null-terminated or length-prefixed nearby.
4. **Confirm with the game:** the engine's own scripts (plain text in many engines) often load the file; their parsing code is the best specification.
5. **Write the reader** as a small, standard-library Python module in `notes/<format>.py` with `read()` and, if needed, `write()`. Test it round-trip: read then write must reproduce the file byte for byte.
6. **Convert** into a format the plugin accepts and place the output in `game/`. Keep the converter; the owner can save it as a patch or a skill.

Document the format in `notes/<format>.md` (fields, offsets, compression) so the next session does not start over.
