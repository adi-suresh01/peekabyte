# Harbor sync service

Harbor keeps a local folder and a remote store in step. It watches for changes, works out the smallest set of uploads, and sends them in order. This page explains how it is put together, how to run it, and what to check when it misbehaves.

The service is **deliberately small**. It has one process, one config file and one log. Everything it knows can be rebuilt from the folder and the store, so deleting its state is *always* safe.

## Quick start

Install the binary, point it at a folder, and start it. The first run does a full scan, so expect it to take longer than later ones.

```bash
# install and start with the default config
brew install harbor
harbor init ~/Documents/notes
harbor run --verbose
```

Once it is running, `harbor status` prints a one-line summary. If the word `idle` appears, everything is up to date.

## How it works

Each change passes through three stages. A stage only hands work forward when it has finished, which keeps the order predictable even when many files change at once.

1. **Watch.** The watcher collects file events and waits for a quiet moment.
   - Events for the same path are merged.
   - Temporary files are ignored.
     - This covers names that start with `.` or end with `~`.
2. **Plan.** The planner compares the folder with the last known state.
3. **Send.** The sender uploads in small batches and records each result.

> A batch that fails is retried three times. After that the service stops and says why, because silently skipping a file is worse than stopping.

### Stages and limits

| Stage | Runs on | Limit | What happens at the limit |
|---|---|--:|---|
| Watch | one thread | 10,000 events | Falls back to a full scan |
| Plan | one thread | 500 MB of state | Splits the folder by subfolder |
| Send | four workers | 32 files per batch | Starts another batch |
| Record | one thread | none | Appends to the log |

### Planning in code

The planner is a single function. It takes two snapshots and returns the difference, and it never touches the disk or the network. That makes it easy to test.

```rust
/// Work out what has to change to make `remote` match `local`.
pub fn plan(local: &Snapshot, remote: &Snapshot) -> Vec<Action> {
    let mut actions = Vec::new();
    for (path, entry) in local.iter() {
        match remote.get(path) {
            None => actions.push(Action::Upload(path.clone())),
            Some(old) if old.hash != entry.hash => {
                actions.push(Action::Replace(path.clone()));
            }
            Some(_) => {}
        }
    }
    for path in remote.paths().filter(|p| !local.contains(p)) {
        actions.push(Action::Remove(path.clone()));
    }
    actions
}
```

Removals come last on purpose. If the service stops halfway, the store has too many files instead of too few.

#### Why hashes and not dates

Dates change when a file is copied, restored from a backup, or touched by another tool. A hash changes only when the content does. Hashing costs some reading time on the first scan, but later scans reuse the recorded value unless the size or the date moved.

## Configuration

Settings live in `harbor.toml`, next to the folder being watched. Every setting has a default, so an empty file is valid.

```toml
[watch]
quiet_ms = 400          # wait this long after the last event
ignore = ["*.tmp", ".cache"]

[send]
workers = 4
batch = 32
retry = true
```

| Setting | Default | Notes |
|---|---|---|
| `quiet_ms` | 400 | Raise this if an editor saves in several steps |
| `ignore` | empty | Patterns match the *name*, not the full path |
| `workers` | 4 | More workers help only on fast connections |
| `batch` | 32 | Smaller batches recover faster after an error |
| `retry` | true | Turn off to stop on the first failure |

##### A note on ignore patterns

Patterns are checked in order and the first match wins. A pattern that starts with `!` brings a file back after an earlier pattern removed it.

## When something looks wrong

Start with the log. Each line has a time, a stage and a short message, and the last few lines usually name the file that caused trouble.

- **Nothing is uploading.** Check that the folder in the config exists. A renamed folder looks like an empty one.
- **The same file uploads again and again.** Another program is rewriting it. Find out which one, or add the file to `ignore`.
- **Memory keeps growing.** This should never happen. Please keep the log and open an issue.

If the log does not help, stop the service, delete the `.harbor` folder and start again. The next run rebuilds it from scratch and nothing is lost.

---

###### Related reading

See the [design notes](design.md) for the reasoning behind the three stages, and the [release checklist](release.md) before publishing a new version.
