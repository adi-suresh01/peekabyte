# Peekabyte

A tiny file viewer for macOS that looks and feels like VS Code, in about 40 MB of
memory instead of 1.3 GB. Markdown with diagrams and formulas, PDFs, images and code.
Written in Rust with macOS's own views: no browser inside, no background processes.

![A markdown file with a diagram and a formula open in Peekabyte](docs/screenshots/peekabyte.png)

Files open in tabs next to a folder sidebar, and text can be edited. Everything else
opens in its usual app. Programs and scripts are never run.

## Install

Needs macOS 14 or later and [Rust](https://rustup.rs).

```sh
scripts/install.sh
```

This puts `Peekabyte.app` in `~/Applications` and the `md` command in
`~/.local/bin`. Run it again to update.

```sh
md .            # open a folder
md notes.md     # open a file
md              # bring back what was open last
```

To open markdown files with a double click, choose Get Info on one in Finder,
pick Peekabyte under "Open with", and click "Change All". The app never makes itself
the default.

## Shortcuts

| Keys | Action |
|---|---|
| Cmd+Shift+V | Switch between the page and its raw text |
| Cmd+S | Save |
| Cmd+P | Go to a file by a few letters of its name |
| Cmd+O, or + in the sidebar | Open a file or folder |
| Cmd+W, Cmd+Shift+T | Close a tab, bring it back |
| Ctrl+Tab, Ctrl+Shift+Tab | Next and previous tab |
| Cmd+Shift+F, or the magnifier in the sidebar | Search in all files of the folder |
| Cmd+F | Find in the file. Up and Down, or the arrows, go through the matches |
| Cmd+G, Cmd+Shift+G | Next and previous match, also without the bar |
| Cmd+Option+F | Find and replace, in raw text |
| Escape | Put find and its marks away |
| Cmd+=, Cmd+-, Cmd+0 | Zoom in, out, back to normal |
| Cmd+B, or the button at the top right | Show or hide the sidebar |
| Cmd+Shift+E | Go to the sidebar |

In the sidebar, one click previews a file and a double click keeps its tab.
Right-click for new files, renaming and Move to Trash.

The theme is under View > Theme: dark, light, or the same as macOS.

Files that a document names in code, such as `src/main.rs:42`, can be clicked and
open at that line. Those that are not there are crossed out in red, so you see
where a document is out of date.

![The line that a document named, in the light theme](docs/screenshots/tabs.png)

Mermaid diagrams and formulas in TeX are drawn right on the page. Click a diagram to
see it large, then zoom and drag. Escape goes back.

The number at the top right is the memory that the app takes right now. View >
Memory in Title Bar hides it.

In a PDF, drag to select, double click for a word, three clicks for a line, and
Cmd+A for everything. Cmd+C copies, Cmd+F finds, and links can be clicked.

## Your files

- Nothing is saved until you press Cmd+S. A save either finishes or leaves the
  old file as it was.
- Unsaved edits survive a crash or power loss. Copies are kept in
  `~/Library/Application Support/Peekabyte` until you save or give up the edits.
- If another program changes an open file, the page updates by itself. If you
  have unsaved edits, they stay, and saving asks first.
- The network is used only for images that a markdown file loads over https.

## Changing the theme

Every color is in `crates/core/src/theme.rs`. Change it there and run
`scripts/install.sh`. A test makes sure no color hides anywhere else.

## Development

```sh
cargo test --workspace --features peekabyte/drive   # all tests; drives the real app
scripts/measure.sh one ten churn image           # memory, fails over its limits
scripts/measure.sh speed                         # launch and opening times
```

`crates/core` holds everything that is not user interface, `crates/app` the macOS
views. The `drive` feature adds a test driver and is not in the installed app.
[The decisions](docs/decisions.md) explain the choices, and
[the measurements](docs/measurements.md) show what they achieved.

## Limits

- Formulas are only read between dollar signs and in `math` blocks, not in `\(` or `\[`.
- A table with thousands of rows takes a second or two to open.

[Decisions and known gaps](docs/decisions.md) has the complete list.

## License

[MIT](LICENSE). The font for formulas is STIX Two Math, under the
[SIL Open Font License](crates/app/fonts/OFL-STIXTwoMath.txt).

Peekabyte is not made by Microsoft and has nothing to do with it. The colors are those
of VS Code's default themes.
