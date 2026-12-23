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
`md_view.rs` keeps it at 8 bits. One-file figures vary because macOS sometimes
keeps a cheaper gray-only picture until the page is redrawn.
