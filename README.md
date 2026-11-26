# tagforge

A Rust re-implementation of the core workflow of **Mp3tag 3.36.1** (the
Windows tag editor). It was built by studying the shipped program with
REA + Ghidra and reading its data files. It also adds one new feature:
**zooming the main window**.

> This is a *clean-room* reconstruction. Mp3tag is closed-source C++, so no
> code was translated. Behaviour, file formats, names and shortcuts were
> recovered from the binary's strings and the files that ship with it.
> The actual tag parsing is done by the [`lofty`](https://crates.io/crates/lofty) crate.

## Running

```powershell
cargo run --release                       # start empty
cargo run --release -- "D:\Music\Queen"   # open a folder on start-up
cargo test                                # 49 unit/integration tests
```

You can also drag folders or files from Explorer onto the window.

## Building the installer

Needs [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`winget install JRSoftware.InnoSetup`).

```powershell
powershell -ExecutionPolicy Bypass -File installer\build.ps1
```

This builds the release exe and writes `target\installer\tagforge-<version>-setup.exe`.
The installer puts the exe and the `data` folder in Program Files, adds Start menu
and (optionally) desktop shortcuts, and can add an "Open in tagforge" item to the
Explorer folder right-click menu. It installs per-user without admin rights unless
you choose "all users". You can remove it from Settings > Apps.

## Features

| Feature | Where | Shortcut |
|---|---|---|
| Open / add folder (recursive) | File, toolbar | Ctrl+D |
| File List with sortable, resizable, hideable columns | main area, View > Columns | click header |
| Tag Panel: edit 10 fields + filename, multi-file editing with `< keep >` | left panel | Ctrl+Q toggles |
| Save tag | File, toolbar, panel | Ctrl+S |
| Prompt before losing unsaved Tag Panel edits (Save / Don't save / Cancel) | on selection change, close, batch ops | |
| Undo / Redo of every file-changing operation (30 steps, named like "Undo Tag - Filename") | Edit, toolbar ↶ ↷ | Ctrl+Z / Ctrl+Y |
| Auto-numbering wizard: start, leading zeros, totals, restart per folder, disc numbers | Tools, toolbar | Ctrl+K |
| **Online lookup (MusicBrainz + Cover Art Archive):** search, pick a release, match files to tracks (by order, track tags, filename or title), choose fields, cover size; undoable | Tag Sources, toolbar 🌐 | |
| Remove all tags | File | Ctrl+R |
| Convert Tag → Filename (sub-folders with `\`) | Convert | Alt+1 |
| Convert Filename → Tag (`%dummy%` to skip) | Convert | Alt+2 |
| Convert Tag → Tag | Convert | Alt+5 |
| Action groups (`*.mta`): replace, case conversion | Actions | Alt+6 |
| Export via templates (`*.mte`): CSV, playlists, lists | File | Ctrl+E |
| Cover art: view, add/replace, remove, extract, adjust (resize to JPEG) | cover box in Tag Panel, Cover menu, right-click | Ctrl+Alt+A |
| Drop an image on the window → pending cover for the selection | anywhere | |
| Batch: import `cover.jpg`/`folder.jpg` from folder, export to `cover.jpg`, adjust all | Cover menu | |
| Filter (`queen`, `artist:queen`, `-live`, `"two words"`, `_covers:0`) | toolbar | F3 |
| Select all / invert / remove from list / arrow keys | Edit | Ctrl+A / Ctrl+Shift+A / Del |
| **Zoom in / out / reset** (new) | View > Zoom, status bar | Ctrl+= / Ctrl+- / Ctrl+0, Ctrl+wheel |
| **Colour themes** (new): Dark (default), Light, Dark blue, Gray | View > Theme | |

The zoom level (50 % to 300 %), the theme, the format strings, the folders and the hidden
columns are saved between runs.

Supported formats: MP3, FLAC, OGG/Opus/Speex, M4A/MP4/AAC, APE, WavPack,
Musepack, WAV and AIFF. Tags: ID3v1/v2, APEv2, Vorbis Comments, MP4 and RIFF INFO.

## Code tour

Read the modules roughly in this order. Each file opens with a doc comment
that explains its job and the reverse-engineering evidence behind it.

```
src/
  main.rs     entry point, window options, module map
  model.rs    Field enum + AudioFile (one row of the File List), %placeholders%
  tag_io.rs   read/write/remove tags with lofty, directory scanning, pictures
  cover.rs    cover art: format sniffing, decode/resize, folder images
  script.rs   format-string engine: %field%, $functions(), 'quotes'
  convert.rs  Tag->Filename, Filename->Tag, Tag->Tag (pure functions + rename)
  actions.rs  .mta action-group parser and executor
  export.rs   .mte export-template parser ($filename, $loop/$loopend)
  filter.rs   filter box syntax
  zoom.rs     NEW: zoom state, shortcuts, Ctrl+wheel
  theme.rs    NEW: Dark / Light / Dark blue / Gray colour themes
  undo.rs     undo/redo history: snapshot before, restore (and invert) after
  numbering.rs auto-numbering logic (pure, previewable)
  musicbrainz.rs MusicBrainz/Cover Art Archive client: JSON types, rate limit, field mapping
  tag_sources.rs lookup dialog, background worker, file/track matching, apply
  app.rs      application state + the logic behind every menu item
  views.rs    draws menu, toolbar, Tag Panel, File List, status bar
  dialogs.rs  draws converter/actions/export/confirm/about windows
build.rs      embeds assets/icon.ico + version info into the .exe (winresource)
assets/
  make_icon.ps1  draws the app icon; run it, then `cargo build`, to change the icon
  icon.ico       multi-size icon embedded in the .exe (16-256 px)
  icon.png       256 px copy used as the window/taskbar icon (main.rs)
data/
  actions/    sample *.mta action groups (you can point at Mp3tag's own folder)
  export/     sample *.mte export templates
```

Architecture in one sentence: `views.rs`/`dialogs.rs` *draw* and call methods
on `TagForgeApp` (`app.rs`). Those methods use the pure modules (`script`,
`convert`, `actions`, `export`, `filter`) and `tag_io` to touch the disk.

## What was learned from the binary (REA + Ghidra)

| Evidence | Used for |
|---|---|
| x86-64 PE, 40,496 functions, PDB `Mp3tag64.pdb` (not shipped), version 3.36.1 | scope: a native C++ app, so it has to be re-implemented rather than ported |
| Strings `ID3v1`, `APEv2`, `VorbisComment`, `Invalid ID3v2.4 extended header`, statically linked `libVorbis 1.3.7` | which tag formats to support (`tag_io.rs`) |
| Script function names in `.rdata` near `0x140945xxx`: `caps`, `cutleft`, `cutright`, `left`, `right`, `regexp`, `replace`, `trim`, `upper`, `lower` | the function set in `script.rs` |
| `_filename`, `_filename_ext`, `_DIRECTORY`, `_TAG`, `_length` | `%_placeholder%` names in `model.rs` |
| No "zoom" string except the Win32 import `IsZoomed` | confirms zoom is a new feature |
| `_C_MNU_COVER_ADD` "Add cover...\tCtrl+Alt+A", `_M_STR_COVERVARIES` "Cover varies", `_C_MANAGECOVERS_ACC_COVERINSOMEFILES` "Cover in {1} files", `_M_STR_ACTION_ADJUSTCOVER_*`, `_M_STR_ACTION_IMPORTCOVER` / `EXPORTCOVER` | cover features and wording (`cover.rs`, cover box) |
| `lang/English.lng` menu keys (`_C_MNU_CON_TTF` = "Tag - Filename\tAlt+1", ...) | menu layout and shortcuts |
| `data/actions/*.mta`, `export/*.mte`, `data/empty.mte` | the action and export file formats |

### Assumptions (inferred, not proven)

- `.mta` case-conversion modes: `0` lower, `1` Mixed Case, `2` UPPER,
  `3` Sentence. Only mode `1` appears in the samples.
- `.mta` replace flag `3=`: bit 0 = case-sensitive. All samples use `0`.
- `$if()` treats `""` and `"0"` as false. Boolean functions return `"1"` or `""`.
- In exports, `$loop` groups keep their File List order instead of being re-sorted.

## Known limitations / ideas for later

- Tag Sources: MusicBrainz only (Discogs' search API needs a personal
  access token, so it isn't built in yet). Requests are limited to one per
  second as MusicBrainz requires; "server busy" answers are retried
  automatically. No "Text file → Tag".
- The live lookup test talks to the real servers and is skipped by default:
  `cargo test -- --ignored live_lookup`.
- Undo restores this app's fields, the filename and the front cover. After
  "Remove tag", extra tag formats (e.g. an ID3v1 copy) aren't recreated.
  The history is kept in memory only (cleared on exit).
- MP4/M4A store track numbers as integers, so leading zeros ("01") can't be
  kept there; ID3v2, Vorbis and APE keep exactly what you type.
- Covers: only the *front* cover is edited (back covers etc. are kept on
  replace, removed on "Remove"); no "Manage covers" dialog for picture
  types/descriptions; "Adjust" always outputs JPEG with proportional scaling.
- Only the primary tag of each file is written (for example ID3v2.4 on MP3).
- Mp3tag's filter language (`artist HAS x AND ...`) is replaced by a simpler
  search-box syntax.
- Workaround in `tag_io::remove_tags`: lofty 0.25's
  `TagType::remove_from_path` opens files read-only, so we open the handle ourselves.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
