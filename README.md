# Peekabyte

See what your AI changed in your docs, in a viewer that takes about 30 MB of memory.

Peekabyte looks and feels like VS Code, but only shows files: markdown with diagrams and
formulas, PDFs, images and code. The same markdown file takes 32 MB here and
[840 MB in a fresh VS Code](docs/measurements.md#next-to-vs-code) without extensions.
Written in Rust with macOS's own views: no browser inside, no background processes.

![An AI rewrites two files. Dots mark them in the sidebar, bars mark the new lines, and a shortcut jumps between them](docs/screenshots/peekabyte.gif)

Files open in tabs next to a folder sidebar, and text can be edited. Everything else
opens in its usual app. Programs and scripts are never run.

![A markdown file with a diagram and a formula open in Peekabyte](docs/screenshots/peekabyte.png)

## Install

Needs a Mac with Apple silicon and macOS 14 or later.

```sh
brew install adi-suresh01/tap/peekabyte
peekabyte
```

The second line puts `Peekabyte.app` in `~/Applications` and opens it. After that, `md`
is the shorter name of the same command. If `md` makes folders in your terminal, that is
Oh My Zsh, which uses the name too. `peekabyte` always works.

Or build it yourself with [Rust](https://rustup.rs). That may also work on Macs with Intel,
but nobody has tried. Run it again to update:

```sh
scripts/install.sh
```

Then, in a terminal:

```sh
md .            # open a folder
md notes.md     # open a file
md              # bring back what was open last
gh pr view | md # read a pull request, or whatever else a command prints, as a page
```

Text from another command opens once the command is done. If it has no markdown in it,
such as a list of files or a log, it opens as plain text and keeps its lines.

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
| Cmd+Shift+C | Copy the selected text with its file and lines on top, as in `notes.md:12-30` |
| Cmd+Option+Down, Cmd+Option+Up | Next and previous change since you last looked |
| Cmd+=, Cmd+-, Cmd+0 | Zoom in, out, back to normal |
| Cmd+B, or the button next to the folder name | Show or hide the sidebar |
| Cmd+Shift+E | Go to the sidebar |

In the sidebar, one click previews a file and a double click keeps its tab.
Right-click for new files, renaming and Move to Trash.

The theme is under View > Theme: dark, light, or the same as macOS.

Files that a document names in code, such as `src/main.rs:42`, can be clicked and
open at that line. Those that are not there are crossed out in red, so you see
where a document is out of date.

![The line that a document named, in the light theme](docs/screenshots/tabs.png)

When a file changes while you are not looking, say because an AI rewrote it, it gets a
dot in the sidebar, even if Peekabyte was closed. Open it, and a bar marks each
paragraph, list item and table row that is new.

![Bars next to what is new, and dots at files that changed](docs/screenshots/changes.png)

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
- To know what changed, Peekabyte remembers the names of the last 1,000 files you opened
  and a short number for each paragraph, in the same folder. It never stores your text
  there.
- Text from another command is kept in a temporary folder that only you can read. macOS
  clears it after three days without use.
- The network is used only for images that a markdown file loads over https.

## Changing the theme

Every color is in `crates/core/src/theme.rs`. Change it there and run
`scripts/install.sh`. A test makes sure no color hides anywhere else.

## Development

```sh
cargo test --workspace --features peekabyte/drive   # all tests; drives the real app
scripts/measure.sh one ten churn image scroll    # memory, fails over its limits
scripts/measure.sh speed                         # launch and opening times
scripts/licenses.py                              # after changing dependencies
scripts/release.sh                               # archive and Homebrew formula, in dist/
```

`crates/core` holds everything that is not user interface, `crates/app` the macOS
views. The `drive` feature adds a test driver and is not in the installed app.
[The decisions](docs/decisions.md) explain the choices, and
[the measurements](docs/measurements.md) show what they achieved.

## Limits

- So far it was only used on one Mac, with Apple silicon and macOS 27. Please tell if it
  does not work on yours.
- Formulas are only read between dollar signs and in `math` blocks, not in `\(` or `\[`.
- A table with thousands of rows takes a second or two to open.

[Decisions and known gaps](docs/decisions.md) has the complete list.

## License

[MIT](LICENSE). The font for formulas is STIX Two Math, under the
[SIL Open Font License](crates/app/fonts/OFL-STIXTwoMath.txt). The licenses of the
libraries in the app are [listed here](packaging/third-party-licenses.txt), and come with
the app.

Peekabyte is not made by Microsoft and has nothing to do with it. The colors are those
of VS Code's default themes.
