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
