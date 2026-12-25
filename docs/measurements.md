# Measurements

Physical footprint in MB, measured by `scripts/measure.sh` on macOS 27.2.1,
Apple Silicon. VS Code used about 1300 MB for the same job.

## Task 1: one 6KB markdown file (limit 60)

| Run 1 | Run 2 | Run 3 |
|---|---|---|
| 36.0 | 35.4 | 36.8 |

## Task 2: several files (limit: 10 more than with one file)

| | Run 1 | Run 2 | Run 3 |
|---|---|---|---|
| One file open | 38.0 | 41.5 | 32.4 |
| Ten files open as tabs | 42.2 | 42.0 | 41.5 |
| After opening and closing 20 more files | 41.4 | 41.4 | 42.1 |

The first version reached 54 MB. The files were not the cause: macOS had switched
the picture of the page to 16 bits per color channel.

## Task 5: the complete page

| | Run 1 | Run 2 |
|---|---|---|
| One file open | 40.5 | 40.9 |
| Ten files open as tabs | 41.0 | 40.7 |
| After opening and closing 20 more files | 38.2 | 40.9 |

Launch takes 148 ms (limit 500). Opening takes 38 ms for 32KB (limit 100), about
120 ms for 130KB, and 352 ms for 533KB (limit 1000).

## Task 6: images

| | Run 1 | Run 2 |
|---|---|---|
| One file open | 37.3 | 37.2 |
| Ten files open as tabs | 37.9 | 38.1 |
| After opening and closing 20 more files | 38.0 | 38.1 |
| Before, then after a 6000x4000 image was opened, zoomed and closed | 34.9, 35.2 | 39.8, 37.1 |

A 140KB file with 40 diagrams took 47 MB when opened and 55 MB after scrolling
through all of them, before the two changes below.

Two settings keep the figures low. The window uses the sRGB color space, so macOS
draws with 8 bits per channel. The app also starts itself with two allocator
settings (`memory.rs`), without which a closed image left 24 MB behind.

Figures for the same file still differ by up to 8 MB between runs. macOS sometimes
sets up its graphics hardware for a window and sometimes does not.

## Task 7: with a folder open in the sidebar

| | Run 1 | Run 2 |
|---|---|---|
| One file open | 43.1 | 43.3 |
| Ten files open as tabs | 43.0 | 42.9 |
| After opening and closing 20 more files | 43.3 | 42.9 |
| Before, then after a 6000x4000 image was opened, zoomed and closed | 39.5, 39.7 | 39.5, 39.8 |

## Final figures

Everything built, a folder open in the sidebar.

| | Limit | Run 1 | Run 2 | Run 3 |
|---|---|---|---|---|
| One file open | 60 | 43.8 | 44.1 | 44.3 |
| Added by nine more tabs | 10 | 0.1 | 0.1 | 0.1 |
| Added by opening and closing 20 files | 10 | 0.1 | 0.1 | 0.1 |
| Added by a 6000x4000 image, once closed | 10 | 0.2 | 0.9 | 0.1 |
| Launch, in ms | 500 | 144 | 148 | 145 |
| Opening 32KB, in ms | 100 | 34 | 51 | 62 |
| Opening 533KB, in ms | 1000 | 387 | 412 | 376 |

These were taken on the built-in Retina screen. After the final review, the + and
explorer buttons and the change of name, the same steps on the same screen took 32.8
and 39.4 MB for one file, 39.5 with ten tabs, and 39.2 after the 6000x4000 image.

A 1920x1080 monitor has a quarter of the pixels and takes less: 24.3 MB for one file,
24.1 with ten tabs, and 24.5 after the image. Those three were measured with the
explorer hidden, by a mistake in `measure.sh` that is now fixed.

With search, line numbers and the light theme added, the same steps took 40.0 MB for one
file. A search with 10,000 results left nothing behind: 40.1 MB before, 38.0 after.

| Finding, in ms | Limit | |
|---|---|---|
| In a page of 533KB | 50 | 5 |
| In its raw text, 20,000 matches | 50 | 1 |
| In all files of this project | 200 | 8 |
| In a folder of several thousand notes | | about 60 |

In the first second after launch the app briefly takes about 125 MB, while macOS
sets up its graphics.

A 4 GB log that grew by a line five times cost 0.12 seconds of processor time.

All 13,974 markdown files on the author's Desktop were parsed and laid out without
a crash. The slowest, a table with 10,000 cells, took 2 seconds, and every other
file less than 0.3.

## PDFs

Footprint in MB, window of 1200x800 with the sidebar on the built-in Retina screen,
read 4 seconds after the last action. An empty window takes 19 to 21.

| | Open | After going through it | Closed again | Most, while moving | One scroll step |
|---|---|---|---|---|---|
| 300 pages of text | 20.7 | 20.5 | 27.4 | 45 | 10 ms |
| 48 scanned pages, 64 MB file | 27.3 | 27.4 | 25.9 | 84 | 28 ms |
| 20 pages of dense drawings | 25.3 | 25.1 | 25.7 | 50 | 13 ms |

How it got there, for the scans after going through all of them, in a smaller window:

| Version | MB |
|---|---|
| Apple's PDFKit | 486, and 190 after closing |
| Drawing each page with Core Graphics | 540 |
| The same, opening the document again for each drawing | 36 to 67 |
| One shared picture of what is on screen, document closed at rest | 32 |

After that, a picture without margins and with one byte per pixel for pages without
colors saved another 10 MB in a window of normal size.

All 553 PDFs on the author's Desktop were opened and drawn at the start, middle and
end. 551 were shown, one needs a password and one is an empty file. The median took
22 ms and the slowest 209, and memory never went above 38 MB.

### With selecting, copying, finding and links

The same window, one app at a time, 300 pages of text with 1 million letters, read 3.5
seconds after each step.

| After | MB |
|---|---|
| Nothing, an empty window | 19.5 |
| Opening the file | 20.0 |
| Scrolling through all pages | 20.0 |
| Selecting and copying a word | 19.8 |
| Selecting and copying all 300 pages | 20.8 |
| Finding 10,015 matches, with the bar open | 22.0 |
| Going through 20 of them | 22.1 |
| Closing the bar | 21.4 |

At most it took 25 MB while copying everything, 29 while searching, and 53 while
scrolling fast. Apple's PDFKit alone takes 147 to search the same file in one go.

| Time, in ms | |
|---|---|
| First search, all 300 pages | 595 |
| The next one | 10 |
| What marks add to a scroll step, 20,000 matches | 0.5, at most 10 on a new page |

565 PDFs on the author's Desktop were read without a crash: every letter on the first,
middle and last page of each was inside the page, and all 3,986 links tried lead
somewhere. In 563 files and 1,126 searches, nothing was found less often than by
PDFKit, which misses phrases that go on in the next line.

## Files named in a document, and memory in the title bar

Footprint in MB, 1200x800 with the sidebar on the built-in Retina screen, 8 seconds
after opening. One app at a time, the version before and the one with both.

| | Before | After |
|---|---|---|
| `typical.md` | 39.0 | 37.3 |
| 600 names of files | 36.3 | 36.8 |
| A PDF with 300 pages | 19.6 | 19.8 |

7,251 markdown files on the author's Desktop name 61,126 files. Looking them up took 30 to
55 ms for half of the documents and 1.4 seconds in the largest folder. 1,502 names were
found to be missing. A separate search for each of them found none.

## Diagrams

A page with 7 real diagrams, up to 128 shapes each. Footprint in MB, 1200x800 with the
sidebar on the built-in Retina screen, one app at a time.

| | Open | After scrolling through |
|---|---|---|
| Shown as text, the version before | 35.9 | 31.4 |
| As pictures, drawn from SVG files | 43.0 | 36.3 |
| Shapes, drawn directly on the page | 35.2 | 40.2 |
| Shapes, drawn through strips | 34.1 | 35.8 |

With strips: 36.9 with one of them shown large, and 34.2 once the tab is closed. A page
without color takes less than one with, because macOS picks a smaller buffer for it. That
is the difference to the first line. `typical.md`, which has no diagrams, takes 35.6 MB
and took 35.7 before.

The page opens in 7 ms. The helper takes 5 ms and 2.9 MB for all seven. The first time
after an installation macOS checks it, which takes a tenth of a second. Drawing the
largest diagram takes up to 7.6 ms.

The helper drew 421 of 424 sample diagrams of every type, and the other three are not
diagrams. It never crashed on 3,000 broken ones. One with 1,500 boxes takes too long and
is shown as text.

The app grows from 2.1 to 2.2 MB, and the helper adds 2.0.

## Formulas

Footprint in MB, 1200x800 with the sidebar on the built-in Retina screen, one app at a
time.

| 540 formulas on a page | Open | After scrolling through | Tab closed |
|---|---|---|---|
| Shown as text, the version before | 36.2 | 31.3 | 36.0 |
| Drawn as outlines, through strips | 39.0 | 59.7 | 42.2 |
| Drawn as text in a font | 36.2 | 36.3 | 35.4 |

A real document with 174 formulas takes 35.5 MB and took 34.9 before. It opens in 27 ms.
The helper takes 5 ms for 10 formulas and 52 ms for 536. Every one of 534 formulas from
the author's Desktop is drawn.

The app grows from 2.2 to 2.9 MB because of the font, and the helper from 2.0 to 3.9.

## While scrolling

All figures above were read when nothing moved. While something did, macOS took far more,
which nobody had looked at before. A document of 148 KB with 40 SVG diagrams, 1192x843 at
zoom 1.2 on the built-in Retina screen, read every 10 ms, in MB:

| | Before | After |
|---|---|---|
| Open | 39 to 43 | 33 |
| While scrolling, half of the time | 150 to 171 | 40 |
| While scrolling, at most | 187 to 230 | 70 to 84 |
| The same, five times as fast, at most | | 115 |
| Afterwards | 45 to 58 | 28 to 38 |
| First 5 seconds after launch, at most | 165 | 51 |
| Raw text, moving through it, at most | 161 | 48 |

| Where it went | MB |
|---|---|
| The graphics chip, for drawing text and lines | 99 |
| Diagrams as pixels, and a second copy that `NSImage` keeps of each | up to 48, and 17 each |

What is left while scrolling is mostly the picture of the window, 15 MB, which macOS has
three times in the meantime. Eight passes through the document in a row left nothing
behind.

A scroll step takes 3.3 ms of processor time, and took 0.8. The slowest of the diagrams
takes about 10 ms for a full redraw. All 327 SVG files on the author's Desktop look the
same as before, and 8 of them are slow enough to be kept as pixels.

After this, one file takes 33.6 MB, ten tabs 33.7, and launch 149 ms.

### With a finger on the trackpad

The figures above come from moving the page step by step. In real use the same document
still reached 120 MB, so the test driver now sends what a trackpad sends: a finger that
speeds up, a page that rolls on, and the next flick before it stops. Four flicks each, 120
events per second, in MB. "Before" is the version of the section above, and "after" draws
the page in strips:

| Points per event | Typical, before | Typical, after | At most, before | At most, after |
|---|---|---|---|---|
| 60 | 40 | 29 | 82 | 36 |
| 200 | 40 | 30 | 75 | 39 |
| 400 | 55 | 41 | 107 | 55 |

The figures at most vary by about 10 from run to run. A test counts the pictures instead,
which is exact: a page had 3.02 times what is seen, and now has less than 2.

A step of 60 points takes 1.7 ms of processor time instead of 4.0, because nothing is
drawn twice. Strips of 64 points take 1.9 ms and about as much memory. Strips of 400 take
1.4 ms and up to 20 MB more.

Flicks can be much faster than that, and interrupt each other. The installed app reached
143 MB that way. The highest figures of one run each, in MB, on the same document with its
40 diagrams, before and after a rushing page was drawn less sharp and drawings out of sight
were dropped at once:

| Flicks | Before | After |
|---|---|---|
| 600 points per event, a new one every 0.35 seconds | 71 | 38 |
| 1200, the same for longer | 89 | 45 |
| 2500, the same | 79 | 45 |
| 1500, down and up, each until it stops | 87 | 49 |

In the longer run, the typical figure went from 53 to 30. Runs have to be made one at a
time: windows that cover each other take less. The 143 MB were not reached in a test.

Screenshots of both versions were compared in ten situations: selected text, search
marks, both themes, zoom, a smaller window, raw text and back, tables and diagrams. The
pages are the same in all of them, apart from differences of at most 2 in 255 in one.

## What changed since one last looked

The document from above with its 40 diagrams, in MB, before and with this feature. This is
the most it can take: 1,000 files are remembered, and 382 bars mark half of the document
as new. Two runs each, one at a time.

| | Before | With it |
|---|---|---|
| At rest | 30.8 and 31.0 | 31.5 and 31.7 |
| At most, with 18 fast flicks down and up | 46.9 and 47.0 | 47.7 and 47.7 |
| 2 seconds after that | 33.4 and 33.7 | 34.7 and 34.8 |

On disk, the list of 1,000 files takes 136 KB, and the prints of this document 6 KB.
Launch takes 156 ms, a file of 32 KB 29 ms and one of 533 KB 357 ms.
With the 1,000 files, launching straight into this document takes 275 ms, and took 272.

## Next to VS Code

`fixtures/typical.md`, a file of 6 KB, shown as a page with the folder in the sidebar. Both
on the same Mac, a MacBook with Apple silicon and macOS 27. The figures are the physical
footprint of all processes of the app together, which is what Activity Monitor shows.

| | Processes | MB |
|---|---|---|
| Peekabyte, after 10 seconds | 1 | 31.5 |
| VS Code 1.151, after 25 seconds | 11 | 1,273 |
| The same, after 60 seconds | 11 | 845 |
| The same, after 90 seconds | 11 | 841 |

VS Code started with an empty profile and `--disable-extensions`, with the markdown preview
as the only tab, behind another window. This was one run. An earlier one in front had 1,252
after 22 seconds. With extensions and a real project it takes more.
