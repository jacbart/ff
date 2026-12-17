# ff-nav

A fuzzy file browser for the terminal. Type to filter, Enter to descend, and
`ff-nav` figures out what to do with whatever you land on.

It's a second binary next to `ff` rather than a flag on it, which keeps `ff`
itself under its 1 MiB budget.

One process handles the whole walk. Picking a directory swaps the list out in
place instead of re-running a shell loop, and since it already knows how many
entries there are, the box is exactly the right height — no reserved rows that
never get used.

![ff-nav descending into a directory with icons and size/time columns, toggling the preview with Ctrl+P, going back up through "..", and asking before running an executable](demo/ff-nav.gif)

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

You'll need Rust 1.99+ (see `rust-toolchain.toml`). `cargo install` may warn that
`pin-project-lite` is yanked in the registry; ignore it, the build is fine.

Make sure `~/.cargo/bin` is on your `PATH`:

```bash
export PATH="$HOME/.cargo/bin:$PATH"
```

These are all optional, and `ff-nav` finds them on its own:

| Tool | What you get |
|---|---|
| `bat` | syntax highlighting in file previews (without it, plain text with line numbers) |
| `chafa` or `viu` | images rendered in the preview pane instead of a one-line description |
| `hx` / any `$EDITOR` | the editor that opens for text files |
| `xdg-open` (Linux), `open` (macOS, built in) | opening media, PDFs, archives |

## Usage

```
ff-nav [OPTIONS] [dir]           navigate from dir (default: $PWD)
ff-nav --preview <dir> <item>    internal: the preview dispatcher
```

| Flag | Effect |
|---|---|
| `--icons` / `--no-icons` | Nerd Font glyph per entry type (default: on) |
| `--stat` / `--no-stat` | Right-aligned size and modified time (default: on) |
| `--fullscreen` / `--no-fullscreen` | Start in fullscreen; `C-f` still toggles (default: inline) |
| `--preview-auto` / `--no-preview-auto` | Start with the preview pane open; `C-p` still toggles (default: hidden) |
| `-h`, `--help` | Usage |
| `-V`, `--version` | Version |

| You pick | What happens |
|---|---|
| a directory | descends into it |
| `..` | goes up |
| `.` | "cd here" — quits and `cd`s the shell or pane you came from |
| a text file | opens in `$EDITOR` |
| an executable file | asks first: `[e]xecute / [o]pen in editor / [c]ancel` |
| anything else | hands it to the system opener, and offers your editor if nothing can open it |

Arrow keys move, Enter picks, Esc or Ctrl+C quits. `C-p` shows and hides the
preview pane, which starts hidden, and `C-f` toggles fullscreen. Both of those
stay put as you move: open the pane once and it's still open three directories
down.

To decide whether a file is text, `ff-nav` reads the first 8 KiB and looks at the
bytes rather than trusting the extension. A NUL byte, invalid UTF-8, or more than
5% control characters means binary.

## How rows look

```
  docs/                    -  Dec 14 11:03
  src/                     -  Dec 16 09:12
  Cargo.toml            1.2K  Dec 16 09:12
  README.md             8.4K  Dec 14 11:03
  flake.nix             3.1K  Dec 02 17:44
```

Every row gets an icon, a color for what the entry is, and a size and modified
time pinned to the right edge. The colors follow the same habits as `LS_COLORS`:
directories blue and bold, symlinks cyan, executables green and bold, media
magenta, archives red, everything else left alone in the terminal's own
foreground. Directories show `-` instead of a size, since the number you'd get is
the size of the directory entry itself and tells you nothing. `..` and `.` get no
columns at all.

Times work like `ls`: a clock time for anything in the last six months, the year
for anything older.

**The query only ever sees filenames.** None of the decoration is part of the
item text — it rides alongside it, in the library's `ItemIndicator::Decorated` —
so searching for `Dec` or `K` won't match every row, and the match underline
still lands on the right letters. If the list pane gets too narrow to fit both,
the size and time are dropped rather than the filename cut short. That's what
happens when `C-p` halves the pane.

Icons need a Nerd Font. They're taken from the Font Awesome block that every
patched font has shipped for years, plus one devicons glyph for `.rs`. If you
don't have a patched font, pass `--no-icons` or set `FF_NAV_ICONS=0`; the rows
stay lined up either way.

## Previews

`C-p` opens a pane on the right. Directories list their contents with the same
icons and colors as the main list, text files go through `bat` if you have it,
and anything else gets a one-line description of what it is and how big.

Images are rendered in place if `chafa` or `viu` is installed — `chafa` first if
both are. It has to be a renderer that draws with text and ANSI colors, because
the pane parses what it gets into its own cell buffer: the kitty and iTerm2
graphics protocols would arrive as stripped noise rather than a picture, so
`chafa`'s symbol mode and `viu`'s half-blocks are what work here.

Size is worked out from the terminal, on the assumption that the pane is roughly
half of it. If you want something else, set `FF_NAV_IMAGE_CMD` to a command of
your own and size it yourself — the file path gets appended:

```bash
export FF_NAV_IMAGE_CMD='chafa --format=symbols --size=50x25 --dither=ordered'
```

If the renderer fails or isn't there, you get the one-line description instead.

## Shell integration

### tmux — `prefix + C-f`

```tmux
unbind C-f
bind-key C-f display-popup -y 55% -h 75% -w 75% -E -d '#{pane_current_path}' "ff-nav"
```

Run `tmux source-file ~/.tmux.conf`, then hit `prefix` followed by `C-f`. Keep
the `-d '#{pane_current_path}'` — without it, popups open in `$HOME` instead of
wherever you were.

A popup already owns its window, so inline mode just leaves the box floating in
empty space. `--fullscreen --preview-auto` makes it fill the popup with the
preview pane open from the first frame:

```tmux
bind-key C-f display-popup -y 55% -h 75% -w 75% -E -d '#{pane_current_path}' \
  "ff-nav --fullscreen --preview-auto"
```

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

`C-f` is normally `forward-char`, so drop whichever `bindkey` line covers a
keymap you'd rather leave alone. On zsh-helix-mode, add
`bindkey -M hxins '^F' ff-nav-widget`.

## How "cd here" reaches the caller

A process can't change its parent's directory, so picking `.` reports the path
back out instead, using the first channel that's available:

1. `$FF_NAV_CD_FILE` — writes the path to that file. This is what the zsh widget
   above relies on: it makes a temp file, then `cd`s to whatever shows up in it.
2. Inside tmux — `tmux send-keys` types `cd <dir>` into the calling pane. A
   `display-popup` has no pane of its own, so an untargeted `send-keys` lands on
   the pane the popup came from.
3. Otherwise — prints the path to stdout.

## Environment

| Variable | Effect |
|---|---|
| `FF_NAV_EDITOR` | editor for text files; falls back to `$VISUAL`, `$EDITOR`, then `hx` |
| `FF_NAV_OPENER` | system opener; falls back to `xdg-open`, then `/usr/bin/open` |
| `FF_NAV_CD_FILE` | file to write the "cd here" path into (see above) |
| `FF_NAV_ICONS` | `0`, `false` or `no` turns icons off, same as `--no-icons` |
| `FF_NAV_STAT` | `0`, `false` or `no` turns the size/time column off |
| `FF_NAV_FULLSCREEN` | `1`, `true` or `yes` starts fullscreen, same as `--fullscreen` |
| `FF_NAV_PREVIEW` | `1`, `true` or `yes` starts with the pane open, same as `--preview-auto` |
| `FF_NAV_IMAGE_CMD` | command to render images with; the path is appended. Overrides the `chafa`/`viu` autodetection |

## Implementation notes

- Each directory is one call to `run_tui_with_indicators_resumable` with a fresh
  list of items. Nothing is spawned and the terminal isn't torn down in between.
  Both halves of that name are doing work: *resumable* is what carries `C-f` and
  `C-p` from one directory to the next, and *indicators* is what carries the
  icon, color and stat column — which is why this uses the command channel rather
  than the plain item channel.
- Previews re-run `ff-nav [--no-icons] --preview <dir> <item>`. The directory is
  passed in rather than inherited, because `ff` runs preview commands from the
  *caller's* working directory, not the one being listed. `--preview` comes last
  in the template so the item name `ff` appends stays positional even if it
  starts with a dash, and the icon flag tags along so a directory preview matches
  the list it's previewing.
- The system opener is spawned, not waited on, so a tmux popup can close without
  hanging around for a GUI app. But a desktop with no handler fails immediately,
  and that used to be thrown away along with its stderr — which looked exactly
  like nothing happening. It now gets half a second to either succeed or fail,
  and a failure is reported with the opener's own reason before offering the
  editor.
- `ff-nav` needs the `input` feature on top of `tui`. The stat column converts
  timestamps to local time with `libc::localtime_r`, and `libc` comes in with
  `input`. `bin/ff` already enables both through `cli`, so its size doesn't move.
- The height passed in is `count + 2`, which is the exact fit. `--height` is a
  ceiling that shrinks to fit anyway (see `calculate_height_for`), so handing it
  the real number means no rows get reserved and then thrown away.
