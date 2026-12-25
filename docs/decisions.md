# Decisions and known gaps

Choices made while building version 1 that the design left open, and what each
costs. Where nothing is said about VS Code, Peekabyte does the same.

## Different from VS Code

- Return opens the file chosen in the sidebar. VS Code renames it; here that is in
  the right-click menu. Space previews.
- Each folder has a window of its own, also when it is opened with + or Cmd+O. VS
  Code puts it in place of the folder that is open.
- The app quits when its last window closes, and brings it back at the next launch.
- `md FILE` while the app is closed opens only that file and forgets the tabs of the
  last session. VS Code does this too, unless set otherwise.
- Copying from a page gives plain text, without colors or other formatting.
- Links that start with `/` start at the disk root, not at the project.
- GIFs move in their own tab and show their first frame inside markdown.
- GitHub alerts (`> [!NOTE]`) get a bold title instead of a titled box.
- Quick open without a query lists files by the length of their path, not by when
  they were last used.
- Rows of the sidebar have no hover color.

## Opening

- A page is laid out in full at once. Laying out only what is visible drew text late
  and lost gaps. 533 KB take about 0.4 s and 4.4 MB about 6 s.
- A table with 10,000 cells takes 2 s, because macOS can't lay out part of a table.
- Only raw text over 256 KB is laid out while scrolling, so its scroll bar may be a
  little off.
- Files over 5 MB show their first 5 MB and can't be edited.
- Blocks nested deeper than 64 are flattened.
- An 879 KB YAML file on a single line takes 16 s, for its colors.
- The scroll bar of a page is always there if macOS is set to show scroll bars.

## Images

- SVGs are rewritten before macOS draws them, for embedded fonts, lists of fonts and
  centered labels. Fonts in them stay loaded until the app quits.
- SVGs are drawn from their lines each time and are not kept as pixels, which took up to
  18 MB for each. One that takes longer than 12 ms is turned into pixels after all.
- Decoded photos share 24 MB while scrolling. One second after it stops, only those on
  screen and one screen further stay. The rest are loaded again when scrolled to.
- The window uses the sRGB color space, which mutes very vivid photos slightly.

## Finding

- Upper and lower case never matter. There are no switches for case, whole words or
  patterns.
- Find on a page looks at what is shown: not at closed sections, nor at the address of
  a link. A result of a folder search that is not on the page leads to the nearest one
  that is.
- The find bar covers the top right corner. A match in the first lines of a page can be
  under it.
- A folder search leaves out what git ignores, folders such as `node_modules`, pictures,
  programs, and anything past the first 5 MB of a file. It shows up to 10,000 results.
- Results do not follow later changes on disk. Typing in the box searches again.
- Up and Down go through the results without opening them, and Return opens one.

## Line numbers and themes

- Only raw text and code have line numbers. Files whose lines end in a lone carriage
  return, as before 2001, count as one line.
- The light theme is VS Code's Light Modern. Dark stays the default.

## Files named in a document

- Only code marks and links count, not plain text. `find.rs` can mean a file anywhere in
  the project, if there is only one with that name.
- The project is the closest folder with a `.git`, or else the open folder.
- A name is crossed out only if it has a folder that is there and a file that is not.
  Others, such as `Node.js` or `lib/x.js` without a `lib`, stay as they are. So does
  everything in a project that takes longer than 2 seconds to go through.
- Files are looked for on another thread when the page is shown and when one comes back
  to the window, but not while the window stays in front.
- Names with spaces are not recognized, and neither are lines past the end of a file.
- Nothing outside the project and the home folder is looked up, and nothing in folders
  that macOS guards. Other places could make macOS ask for permission or connect to
  another computer.

## What changed

- Only files that were opened before get a dot. New files do not, because in a large
  project there would be too many.
- One is looking at a file while its window has the keyboard. Until then, a change stays
  marked as new. While one is looking, more changes are added to the bars. After that,
  only what is newer counts.
- Bars stay as long as the tab is open, or until something newer comes in while one is
  away. What one writes oneself gets none.
- Parts are compared by what the page shows. Breaking lines elsewhere, moving a paragraph
  or lining up a table is not a change.
- What was taken out can't be marked, because the old text is not kept. If that is all
  that happened, a message says so.
- Raw text, code, images and PDFs get a dot in the sidebar but no bars.
- A file that keeps its length and its date counts as unchanged without being read.
- Bars are layers with one color. Drawn into the page, they took 4 MB more at rest and 18
  more at most, because macOS stores strips in twice the size once they have color.

## Text from the terminal and copying with source

- `md` waits for the other command to end. It does not show text as it comes in.
- Text is a page if it has marks of markdown, or if no two lines follow each other, so
  that nothing is lost. Everything else would run together on a page. JSON and diffs get
  their own endings.
- On a page, the lines that are copied along are those of whole paragraphs, list items,
  tables and blocks of code. In raw text they are exact. A PDF has page numbers.

## Drawings

- Mermaid is laid out by the `mermaid-svg` library in a program of its own,
  `peekabyte-draw`, which runs for a few milliseconds. Its memory is never the app's, and a
  diagram that makes it crash or hang is shown as text while the others are drawn. Each
  gets 2 seconds.
- A page waits 120 ms for its diagrams. After that it is shown without them, and they
  come in later.
- The app keeps lines and labels, not pictures, so diagrams stay sharp at any zoom.
- They are drawn through strips of pixels that are thrown away at once. Drawn directly,
  macOS leaves lines to the graphics chip and keeps 4 MB for that.
- Colors are those of the app. Purple, which many charts have built in, becomes blue,
  unless the diagram chooses its own colors.
- Wide diagrams shrink to fit the page. A click shows them in their own size.
- Copying a page copies the text of a diagram. Find on a page does not look into them.
- Icons, links and animations in diagrams are left out.

## Formulas

- `mathra` lays them out, in the same helper as diagrams. It has the font STIX Two Math
  inside, and so does the app, in `crates/app/fonts` with its license.
- They are drawn as text in that font, with bars for fractions and roots. Drawn as
  outlines, macOS keeps a picture of each one.
- A dollar sign is often money. What is between two of them is a formula if it has TeX in
  it, such as `\theta`, `x^2` or `x_1`, or only signs, numbers and names of one or two
  letters. `$PATH$` and `$5-$10` stay as they are.
- A formula with a mistake or an unknown command stays as it was written.
- Copying gives the TeX. Find on a page does not look into formulas.
- A long formula shrinks to the width of the page. It is not broken into lines.

## Memory in the title bar

- It is the figure that Activity Monitor shows. The first one comes after 2 seconds,
  because the app takes about 50 MB while it starts.

## Drawing without the graphics chip

- macOS draws what is in a window with the graphics chip, and takes 100 MB for that
  whenever something changes. The app starts itself with `CA_ACCEL_BACKING=0`, so that
  the processor does it. A scroll step costs about 2 ms of its time.
- Apple does not document this setting. If a later macOS ignores it, the app looks and
  works the same, but takes 100 MB more while scrolling. `scripts/measure.sh scroll` and
  a test notice that.

## Pages in strips

- macOS keeps one picture as large as the window for a page, and draws into it with each
  step of scrolling. The screen still shows the one before, so it needs three, 14 MB each,
  and up to three more when the page moves fast.
- So the app puts strips of 128 points on the page. Each is drawn once and then only
  moves. Those that are gray take half of the memory, which macOS decides by itself.
- A page that rushes past still needs new strips for the whole window with each step, while
  the screen shows the last few steps. So strips drawn during a rush have one pixel per
  point, a quarter of the memory. A rush is two steps in a row of more than an eighth of
  the window. One such step is a jump, which is sharp at once.
- When the page slows down, one strip turns sharp with each step, and all of them once it
  has stood still for 0.08 seconds. All at once while it moves took 5 to 8 MB more.
- Drawings out of sight are dropped while scrolling goes on, down to about six, because
  making one again takes a millisecond.
- The strips are layers, not views. The picture of a view also covers what can be seen
  around it, which made it worse than before: 256 MB.
- A page that draws itself also draws the layers on it. The strips have to stay out of
  that, or each would keep showing its first picture.
- Raw text is still one picture, because the text cursor and typing need macOS to draw
  it. It takes up to 61 MB while it moves fast.

## PDFs

- Pages are drawn by the app itself. Apple's PDFKit is only loaded to read text, when
  something is selected, looked for or followed for the first time, and its document is
  closed 0.3 seconds later.
- PDFKit has a call for the place of a letter, but it does not count line breaks, so it
  is off by one more letter with each line. The app asks for a selection of one letter
  instead, which is right.
- Search reads the text on another thread, 25 pages at a time, starting at the page on
  show. It keeps the plain text until the find bar closes, about 1 MB for 300 pages.
- A phrase is found across the end of a line, but not when a word is split by a hyphen
  or when it goes on in the next page.
- Scanned pages have no text, unless the scanner added it. The app says so.
- Links to web pages, places in the document and other files work as in markdown. Links
  that start a program or a script do nothing.
- A PDF that forbids copying can be read and searched, but not copied from.
- Searching all files leaves PDFs out, because reading them takes too long.
- Form fields, marked text and notes are not drawn, and a message says so. macOS only
  draws them in PDFKit, which keeps up to 190 MB after a file is closed.
- Files with a password are refused.
- Large scans scroll at about 35 pictures per second, all else at 60.

## Saving

- A save writes a new file and puts it in place of the old one, so a crash never
  leaves half a file. A second hard link to the file keeps the old text, and a link
  whose target is gone becomes a file.
- A read-only file is refused, although the folder would allow replacing it.
- If another program changed the file, a save asks first. Return means "Overwrite".
- New lines get the line ending of the first line. Existing ones never change.
- Saving while an input method is composing writes the unfinished characters.
- Names of about 235 bytes or more can't be saved.
- Cmd+S does nothing on a rendered page whose file was deleted and that has no edits.

## Recovery

- Edits are copied to the app's folder within two seconds.
- After "Reload from Disk" and then a crash, the discarded text can come back.
- With one file edited in two windows, "Don't Save" in one removes the copy for the
  other.
- If the folder of a window is missing at launch, its tabs are forgotten without a
  message.

## Starting and installing

- The last windows come back every time, also when the app starts with a file. That one
  is then in front. A window whose folder and files are all gone stays away.
- The Homebrew formula brings the finished app, because building it takes Rust and some
  minutes. It is not a cask: those are for apps that Apple has checked, which takes a paid
  membership.
- Homebrew may not write into the home folder. So its `peekabyte` command copies the app
  to `~/Applications` when it runs and that is missing or different.
- Paths of the Mac that a release is built on are left out of the programs.

## Opening other things

- Only documents, media and web links are handed to macOS, after following links and
  aliases. Everything else is shown as text or refused.
- Drives formatted as ExFAT or FAT mark every file as a program, so documents such as
  Word files on them are refused.
- A link to a heading that does not exist does nothing. `page.md?plain=1` is not found.

## Sidebar

- Trashing a file closes its tabs, unless one has unsaved edits. Those stay, struck
  through.
- Moving the open folder itself does not strike through its tabs.
- Changes inside linked folders may only show after folding and unfolding them.
- Renaming a file to the name of a deleted one that still has unsaved edits gives two
  tabs with one path.

## Memory

- The app restarts itself once at launch, to turn on two allocator settings that are
  not documented. They save 10 to 25 MB. If macOS drops them, nothing else changes.
