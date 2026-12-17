# ff-nav

A fuzzy file navigator built on the `ff` library. It ships as a second binary
alongside `ff`, so `bin/ff` keeps paying nothing for it and stays inside its
1 MiB budget.

One process serves the whole session: choosing a directory swaps the item list
in place instead of re-exec'ing a shell loop, and because the item count is
known up front the box is sized exactly rather than over-reserved.

![ff-nav descending into a directory, toggling the preview with Ctrl+P, going back up through "..", and asking before running an executable](demo/ff-nav.gif)

## Install

```bash
git clone https://github.com/jacbart/ff.git
cd ff
cargo install --path .     # installs BOTH `ff` and `ff-nav` into ~/.cargo/bin
```

With Nix:

```bash
nix build
./result/bin/ff-nav --help
```

Requirements: Rust 1.99+ (see `rust-toolchain.toml`). `cargo install` may warn
that `pin-project-lite` is yanked in the registry — harmless, it still builds.

Make sure `~/.cargo/bin` is on your `PATH`:

```bash
export PATH="$HOME/.cargo/bin:$PATH"
```

Optional, all auto-detected:

| Tool | What it buys |
|---|---|
| `bat` | syntax-highlighted file previews (without it, plain text with line numbers) |
| `hx` / any `$EDITOR` | the editor opened for text files |
| `xdg-open` (Linux), `open` (macOS, built in) | opening media, PDFs, archives |

## Usage

```
ff-nav [dir]                     navigate from dir (default: $PWD)
ff-nav --preview <dir> <item>    internal: the preview dispatcher
```

| You pick | What happens |
|---|---|
| a directory | descends into it |
| `..` | goes up |
| `.` | "cd here" — closes and `cd`s the calling shell or pane |
| a text file | opens in `$EDITOR` |
| an executable file | asks: `[e]xecute / [o]pen in editor / [c]ancel` |
| anything else | hands it to the system opener |

Arrow keys move, Enter picks, Esc/Ctrl+C quits. **`C-p` toggles the preview
pane**, which starts hidden, and **`C-f` toggles fullscreen**. Both stick while
you move around: open the pane once and it stays open as you descend.

Text and binary are told apart by content, not extension: a NUL byte, invalid
UTF-8, or more than 5% control characters in the first 8 KiB means binary.

## Shell integration

### tmux — `prefix + C-f`

```tmux
unbind C-f
bind-key C-f display-popup -y 55% -h 75% -w 75% -E -d '#{pane_current_path}' "ff-nav"
```

`tmux source-file ~/.tmux.conf`, then `prefix` followed by `C-f`. The
`-d '#{pane_current_path}'` matters: popups otherwise start in `$HOME`.

### zsh — plain `C-f`

```zsh
# ff-nav (C-f): fuzzy navigate + open; the "." entry cds this shell.
function ff-nav-widget() {
  local cdfile dir
  cdfile=$(mktemp)
  {
    exec </dev/tty
    FF_NAV_CD_FILE=$cdfile ff-nav
  }
  dir=$(<"$cdfile")
  command rm -f "$cdfile"
  [[ -n $dir && -d $dir ]] && builtin cd -- "$dir"
  zle reset-prompt
}
zle -N ff-nav-widget
bindkey -M emacs '^F' ff-nav-widget
bindkey -M viins '^F' ff-nav-widget
bindkey -M vicmd '^F' ff-nav-widget
```

`C-f` is normally `forward-char`; drop a `bindkey` line to keep it in a given
keymap. For zsh-helix-mode, add `bindkey -M hxins '^F' ff-nav-widget`.

## How "cd here" reaches the caller

A child process cannot change its parent's directory, so `.` reports the path
back by whichever channel is available, in order:

1. `$FF_NAV_CD_FILE` — the path is written there. This is what the zsh widget
   above uses: it creates a temp file, then `cd`s to whatever lands in it.
2. Inside tmux — `tmux send-keys` types `cd <dir>` into the calling pane. In a
   `display-popup` there is no popup "pane", so an untargeted `send-keys` goes
   to the pane the popup was launched from.
3. Otherwise — the path is printed on stdout.

## Environment

| Variable | Effect |
|---|---|
| `FF_NAV_EDITOR` | editor for text files; falls back to `$VISUAL`, `$EDITOR`, then `hx` |
| `FF_NAV_OPENER` | system opener; falls back to `xdg-open`, then `/usr/bin/open` |
| `FF_NAV_CD_FILE` | file to write the "cd here" path into (see above) |

## Implementation notes

- The navigator runs the TUI once per directory through
  `run_tui_with_config`, feeding it a freshly listed item set. No process is
  spawned and the terminal is not torn down between steps.
- Previews re-exec `ff-nav --preview <dir> <item>`. The directory is passed
  explicitly rather than inherited, because `ff` runs preview commands with the
  *caller's* working directory, not the listed one.
- `TuiConfig::with_height(count + 2)` is used as the ceiling. Since
  `--height` is a maximum that shrinks to fit (see `calculate_height_for`),
  passing the exact fit means nothing is reserved and then abandoned.
