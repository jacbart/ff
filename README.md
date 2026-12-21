# ff - Fuzzy Finder

A fuzzy-finder toolkit for the terminal: a small, fast CLI, a navigator built on
it, and the library both share.

![ff over a directory listing: the box fits its items, typing filters, Esc clears the query, and the selection lands on stdout](docs/demo/ff-basic.gif)

## Installation

```bash
# From source
git clone https://github.com/jacbart/ff.git
cd ff
cargo install --path .

# With Nix
nix build
./result/bin/ff --version
```

This installs two binaries: `ff`, the fuzzy finder, and `ff-nav`, a fuzzy file
navigator with icons, type colors and size/time columns. Its preview pane reads
PDFs, Word documents, spreadsheets, archives and more, through whichever tools
you have installed -- `ff-nav --tools` says which. See
[`docs/ff-nav.md`](docs/ff-nav.md).

To get the three keys the author actually uses -- `C-f` to navigate and open,
`C-r` to search history, `C-n` for notes -- source the widgets in
[`shell/`](shell/) for zsh, bash, fish or nushell, plus the tmux bindings. See
[`docs/WORKFLOW.md`](docs/WORKFLOW.md) for setup and for using `ff` in scripts
of your own.

## Usage

```
ff [OPTIONS] [INPUT]
<command> | ff [OPTIONS]
```

### Options

| Flag | Description |
|------|-------------|
| `-m`, `--multi-select` | Enable multi-select mode |
| `-n`, `--line-number` | Output line numbers (`file:line` for file input) |
| `-f`, `--filter <QUERY>` | Print matches and exit, no TUI (exit 1 when nothing matches) |
| `--height <N>` | Max TUI height in lines (default: 50% of terminal) |
| `--height-percentage <N>` | Max TUI height as % of terminal |
| `--fullscreen` | Start in fullscreen (`Ctrl+F` toggles at runtime) |
| `-p`, `--preview <cmd>` | Preview command (repeatable, `{ext1,ext2}` for filters, `auto` for smart mode, `logs` for the built-in log renderer) |
| `--preview-auto` | Start with the preview pane visible (`Ctrl+P` toggles it) |
| `-l`, `--logs` | Log mode: tint rows by severity, format the selected record in the preview |
| `--follow`, `--no-follow` | Stay on the newest item as input streams in; on by default with `--logs` (TUI only) |
| `--prompt <text>` | Text drawn left of the query (default: `"> "`) |
| `-q`, `--query <text>` | Start with this query already typed; Esc clears it (TUI only) |
| `-b`, `--bottom` | Prompt on the last row with the list above it, fzf-style (TUI only) |
| `--highlight <shell>` | Syntax-highlight items as shell code: `sh`, `bash`, `zsh`, `fish`, `nu` (TUI only) |
| `--help-text` | Show the keyboard help inside the TUI |
| `-h`, `--help` | Show help message |
| `-V`, `--version` | Show version information |

A cancelled finder -- Esc on an empty query, `Ctrl+C` or `Ctrl+Q` -- prints
nothing and exits **130**, the same as fzf, so a caller can tell "nothing picked"
from "picked an empty line".

`--prompt` is measured in `char`s rather than display columns, so a double-width
glyph shifts the query one column into its right half. Prefer a single-width
Nerd Font glyph over an emoji.

Flags may appear before, after, or between inputs. `--` ends flag parsing, so
`ff -- --file-starting-with-dashes` treats the rest as items. Explicit inputs win
over piped stdin, so `ff file.txt` behaves the same inside a pipeline.

### Examples

```bash
# Select from a file
ff items.txt

# Multi-select from a file
ff items.txt -m

# Select from a directory listing
ff ./src/

# Inline items
ff apple banana cherry

# Piped input
ls | ff
cat items.txt | ff -m

# Cap the box height (it already fits the items by default)
ff items.txt --height 10
ff items.txt --height-percentage 50

# Preview with smart auto-detection
ls | ff -p auto --preview-auto

# Preview with custom rules
ls | ff -p 'bat --color=always {rs,toml}' -p 'glow {md}' -p 'cat' --preview-auto
```

The pane starts hidden. `Ctrl+P` toggles it, `Right` focuses it, and `Ctrl+D`
and `Ctrl+U` scroll it in chunks:

![Ctrl+P reveals the preview pane; bat highlights the .rs files and the auto rule handles the rest](docs/demo/ff-preview.gif)

### Logs

`--logs` is for reading a log stream rather than picking a file out of one. The
list stays one line per record -- which is what makes it searchable -- and the
preview pane shows the record under the cursor, formatted:

```bash
# Follow a unit, search its history as it arrives
journalctl -fu nginx | ff --logs

# Structured records: the JSON is searchable, the preview is readable
journalctl -n 2000 -o json | ff --logs

# Works on anything line-oriented
ff --logs /var/log/syslog
kubectl logs -f deploy/api 2>&1 | ff --logs
```

#### Containers

```bash
docker logs -f --tail 2000 api 2>&1 | ff --logs
docker compose logs -f 2>&1 | ff --logs
```

**The `2>&1` is not optional.** A container's stdout and stderr stay separate all
the way through, and `docker logs` writes the stderr half to *its own* stderr --
which is also where ff draws the TUI. Without the redirect those lines never
enter the list at all, and since most runtimes log to stderr, that is usually the
half you wanted. ff cannot detect this from the inside: a stdout-only container
and a missing redirect look identical to it.

A long-running follow keeps every line it has seen, so bound chatty streams at
the source with `--tail` or `--since` rather than letting the buffer grow for
hours.

Rows are tinted by severity -- errors red and bold, warnings yellow, debug and
trace grey -- and the preview understands four shapes:

| Input | Preview |
|---|---|
| JSON object | `time`/`level`/`source` header, the message as a wrapped block, remaining fields as an aligned table, journald's `_`-prefixed fields grey at the bottom |
| `journalctl`/syslog | split into `time`, `host`, `unit`, `pid` and the message |
| logfmt (`level=error msg="…"`) | one key per line |
| anything else | the raw line, wrapped, with level names, paths, URLs, quoted runs and numbers tinted |

Nothing is spawned to do this -- the renderer is built in, so the pane fills in
the same frame the cursor moves, and lines are wrapped to the pane instead of
truncated. A line that already carries ANSI color keeps it. Timestamps given as
epoch values render in UTC.

`--logs` is shorthand for `-p logs --preview-auto`; `-p logs` on its own gives
the same preview with the pane starting hidden, and composes with
extension-scoped rules.

Input is decoded leniently: an invalid byte costs one replacement character
rather than the rest of the stream, and control characters that would corrupt
the frame (tabs, carriage returns, the stray bytes around a raw container log)
are stripped on the way in. ANSI colour is preserved.

#### Following the tail

With `--logs`, ff keeps the cursor on the newest record as records arrive, so a
live stream reads like `tail -f` with a search box. Press `Up` (or any other
cursor key) to stop and read a record; the status line then shows how many lines
have landed since, and `End` jumps back to the tail and resumes following.
`Ctrl+T` toggles it deliberately, which is what you want while already sitting at
the tail. Pausing never stops ingest -- lines keep accumulating behind you, which
is what lets `End` land on the true tail.

Add `--follow` to get the same behaviour for any other streaming source, or
`--no-follow` to turn it off in log mode.

Following orders results by arrival rather than by match score, so that the last
row is always the newest line even while a query is narrowing the list. One
consequence worth knowing: with `--bottom` the list is drawn climbing away from
the prompt, so the newest row sits at the *top* edge of the pane.

### Non-interactive filtering

`--filter` prints every match and exits, so ff can drive scripts and pipelines:

```bash
# Print matches without a TUI
git ls-files | ff --filter src/

# Filter a directory listing
ff --filter help ./src/

# Use the exit code in a script (1 when nothing matches)
if ff --filter wip list.txt >/dev/null; then echo "found work in progress"; fi
```

![multi-select with Tab, then --filter printing matches with no TUI and exiting 1 on no match](docs/demo/ff-filter.gif)

### Input Sources

ff accepts input from multiple sources:

- **Files** -- read lines from a file (`ff items.txt`)
- **Directories** -- list entries in a directory (`ff ./src/`), or force a
  listing for a path that may not exist yet with `ff dir:./src/`
- **Stdin** -- pipe output from another command (`ls | ff`), or name it
  explicitly as `-` (`ls | ff -`)
- **Inline items** -- pass items directly as arguments (`ff a b c`)
- **URLs** -- read from plain-HTTP endpoints (`ff http://host/list`) or Unix
  sockets (`ff unix:///tmp/items.sock`). There is no TLS built in, so for
  `https://` pipe instead: `curl -s https://host/list | ff`

## Controls

| Key | Action |
|-----|--------|
| Type | Filter items in real-time |
| Backspace | Delete the last query character |
| Up/Down | Move through results -- or scroll the preview one line, when it has focus |
| Enter | Select (single) or confirm the selection (multi) |
| Tab | Toggle selection and move down one row (multi-select mode) |
| Space | Toggle selection without moving (multi-select mode) |
| Ctrl+P | Toggle preview pane |
| Right Arrow | Focus preview pane |
| Left Arrow | Focus list |
| Ctrl+U | Scroll preview up |
| Ctrl+D | Scroll preview down |
| Ctrl+F | Toggle fullscreen |
| End | Jump to the newest item and re-attach to a live stream |
| Home | Jump to the oldest item (pauses following) |
| Ctrl+T | Toggle following the tail of a live stream |
| Esc | Return focus to the list, if the preview has it; otherwise clear the query, then exit |
| Ctrl+C, Ctrl+Q | Exit without selection |

With `--bottom` the query moves to the last row and the list is drawn above it,
with the best match adjacent to the prompt -- fzf's default layout. `Up` and
`Down` follow the *visual* direction there, so `Up` walks away from the prompt
and back through the results, the way it does at a bare shell prompt. `Tab`
still steps through the list in rank order.

`Ctrl+U` and `Ctrl+D` scroll by half of *at most 20 lines* rather than half the
pane: the key handler does not see the configured height, so the step is capped
rather than proportional. With the preview focused, `Up`/`Down` scroll it one
line at a time.

## Library usage

`ff` is also a Rust crate, so you can embed the same picker in your own tool.
It is not published to crates.io (the `ff` name there belongs to an unrelated
finite-field crate), so add it as a git dependency:

```toml
[dependencies]
ff = { git = "https://github.com/jacbart/ff" }
```

See [`docs/LIBRARY.md`](docs/LIBRARY.md) for the tour and
`cargo doc --no-deps --open` for the reference. The matcher is usable on its
own with `default-features = false`, which pulls in no dependencies at all.

## Development

See [`AGENTS.md`](AGENTS.md) for the rules and the gates a change has to pass,
and [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for how the engine, TUI and
CLI fit together.

```bash
nix develop            # pinned toolchain dev shell
nix build              # ./result/bin/ff
nix flake check        # build + the compiled-size budget
cargo test             # unit, integration, and doc tests
```

## License

MIT License - see LICENSE file for details.
