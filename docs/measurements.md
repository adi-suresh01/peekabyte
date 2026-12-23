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
the picture of the page to 16 bits per color channel. `use_plain_color` in
`page.rs` keeps it at 8 bits. One-file figures vary because macOS sometimes
keeps a cheaper gray-only picture until the page is redrawn.

## Task 5: the complete page

| | Run 1 | Run 2 |
|---|---|---|
| One file open | 40.5 | 40.9 |
| Ten files open as tabs | 41.0 | 40.7 |
| After opening and closing 20 more files | 38.2 | 40.9 |

Launch takes 148 ms (limit 500). Opening takes 38 ms for 32KB (limit 100), about
120 ms for 130KB, and 352 ms for 533KB (limit 1000).
