# ff - Fuzzy Finder

A fuzzy-finder toolkit for the terminal: a <1 MiB CLI, a navigator built on it,
and the library both share.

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

To get the two keys the author actually uses -- `C-f` to navigate and open,
`C-r` to search history -- source the widgets in [`shell/`](shell/) for zsh,
bash, fish or nushell, plus the tmux bindings. See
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
| `-p`, `--preview <cmd>` | Preview command (repeatable, `{ext1,ext2}` for filters, `auto` for smart mode) |
| `--preview-auto` | Start with the preview pane visible (`Ctrl+P` toggles it) |
| `--prompt <text>` | Text drawn left of the query (default: `"> "`) |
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
- **URLs** -- read from HTTP/HTTPS endpoints (`ff https://host/list`) or Unix
  sockets (`ff unix:///tmp/items.sock`)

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
| Esc | Return focus to the list, if the preview has it; otherwise clear the query, then exit |
| Ctrl+C, Ctrl+Q | Exit without selection |

`Ctrl+U` and `Ctrl+D` scroll by half of *at most 20 lines*, not by half the pane
-- the key handler does not see the configured height, so the step is capped
rather than proportional (`available_height_for_preview` in `src/tui/events.rs`).
With the preview focused, `Up`/`Down` scroll it one line at a time.

## Library Usage

ff can also be used as a Rust library for embedding fuzzy selection in your own tools.

Note the default differs from the CLI's: `TuiConfig::default()` is **fullscreen**,
so `run_tui`, `FuzzyFinderSession::new` and `FuzzyFinderWithIndicators::new` take
the whole terminal. The CLI starts inline unless given `--fullscreen`. Either way
`Ctrl+F` switches at runtime; to start inline from the library, build a config as
in [Configuration](#configuration) below.

### Basic Session

```rust
use ff::FuzzyFinderSession;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (session, tui_future) = FuzzyFinderSession::new(true);
    let runner = tokio::spawn(tui_future);

    session.add("apple").await?;
    session.add("banana").await?;
    session.add_batch(vec!["cherry", "date"]).await?;

    let result = runner.await??;
    println!("Selected: {:?}", result);
    Ok(())
}
```

### With Per-Item Indicators

For tasks that need status indicators on each item (e.g., showing progress):

```rust
use ff::{FuzzyFinderWithIndicators, ItemIndicator, GlobalStatus};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (session, tui_future) = FuzzyFinderWithIndicators::new(true);
    let runner = tokio::spawn(tui_future);

    session.add_with_indicator("task1", ItemIndicator::Spinner).await?;
    session.add_with_indicator("task2", ItemIndicator::Spinner).await?;
    session.add("task3").await?;

    session.set_indicator("task1", ItemIndicator::Success).await?;
    session.set_indicator("task2", ItemIndicator::Error).await?;
    session.set_global_status(GlobalStatus::Ready(Some("All done!".into()))).await?;

    let result = runner.await??;
    println!("Selected: {:?}", result);
    Ok(())
}
```

**Available indicators:**
- `ItemIndicator::Spinner` -- animated spinner
- `ItemIndicator::Success` -- green checkmark
- `ItemIndicator::Error` -- red X
- `ItemIndicator::Warning` -- yellow warning
- `ItemIndicator::Text(String)` -- custom text
- `ItemIndicator::ColoredText(String, Color)` -- custom colored text
- `ItemIndicator::Decorated { .. }` -- a colored glyph, a color for the item text
  itself, and a dimmed right-aligned trailing column. The trailing column sits
  outside the matched text, so it can hold metadata the query should not see --
  this is what gives `ff-nav` its icons, type colors and size/time columns. It is
  dropped rather than truncated when the pane is too narrow.
- `ItemIndicator::None` -- no indicator

`Color` is re-exported as `ff::Color`, so building one of these needs no direct
dependency on crossterm.

### Configuration

```rust
use ff::{TuiConfig, FuzzyFinderSession};

let config = TuiConfig {
    fullscreen: false,
    // A ceiling, not a fixed size: the box shrinks to fit the items once they
    // have all arrived. See `TuiConfig::calculate_height_for`.
    height: Some(10),
    height_percentage: None,
    show_help_text: true,
    show_loading_indicator: true,
    loading_message: Some("Loading...".into()),
    ready_message: Some("Ready".into()),
    preview_rules: vec![],
    preview_auto: false,
    // `None` for the default `"> "`.
    prompt: None,
};

let (session, tui_future) = FuzzyFinderSession::with_config(true, config);
```

## Development

See [`AGENTS.md`](AGENTS.md) for commands and contribution rules, and
[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for how the engine, TUI, and CLI
fit together.

```bash
nix develop            # pinned toolchain dev shell
nix build              # ./result/bin/ff
nix flake check        # build + 1 MiB binary-size budget
cargo test             # unit, integration, and doc tests
```

The release binary is budgeted at **under 1 MiB**; `scripts/check-size.sh`
enforces it and fails CI if the budget is exceeded. The budget measures
`bin/ff` only, so `bin/ff-nav` and the data files in `shell/` do not count
against it. It is still the reason `ff-nav` shells out to external tools for its
document previews rather than taking a zip or XML dependency: Cargo features are
per-package, not per-binary, so a crate added for `ff-nav` is linked into
`bin/ff` as well. One wrinkle: the Nix build sources from git, so a newly
created file under `shell/` or `docs/` has to be `git add`ed before `nix build`
will see it.

## License

MIT License - see LICENSE file for details.
