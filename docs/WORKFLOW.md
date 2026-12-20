# Using ff and ff-nav in a workflow

`ff` and `ff-nav` are two binaries that do one thing each. This page is about
what they look like once they are wired into a shell: two keys you press without
thinking, and a way to build pickers of your own.

If you only want the reference for a flag or an environment variable, that lives
in [`README.md`](../README.md) (`ff`) and [`ff-nav.md`](ff-nav.md) (`ff-nav`).

## The two keys

| Key | What it does |
|---|---|
| `C-f` | Fuzzy-navigate from the current directory. Enter descends, `.` cds your shell there, a file opens in your editor or the system opener. |
| `C-r` | Fuzzy-search shell history. The picked command lands on the command line, ready to edit or run. |

Both run **inline in the pane you are already in** — the box is drawn over a few
rows above the prompt and then cleaned up, so nothing takes over the screen and
nothing has to be torn down.

For `C-f` that is load-bearing rather than cosmetic. Picking the `.` entry means
"cd here", and a process cannot change its parent's directory. `ff-nav` writes
the path to `$FF_NAV_CD_FILE` and the shell widget reads it back and cds. A
popup has no shell of its own to report to, so from a popup `ff-nav` falls back
to typing `cd <dir>` into the pane instead — which works, but leaves the command
in your history and cannot be undone by a cancel. Run it in the pane.

The ready-made widgets are in [`shell/`](../shell/):

```
shell/ff-nav.zsh    shell/ff-history.zsh
shell/ff-nav.bash   shell/ff-history.bash
shell/ff-nav.fish   shell/ff-history.fish
shell/ff-nav.nu     shell/ff-history.nu
shell/ff.tmux
```

Each one is short, commented, and binds exactly one key. Read it before you
source it — you are meant to edit these.

## Setup

Both binaries have to be on `PATH`. Everything below assumes `$FF_SHELL` is
where the files live:

- **from a git checkout** — `FF_SHELL=/path/to/ff/shell`
- **installed with Nix** — `FF_SHELL=<store path>/share/ff`, which in a
  Home Manager module is `${pkgs.ff}/share/ff` (or
  `${inputs.ff.packages.${system}.default}/share/ff` for the flake directly)

### zsh

```zsh
# ~/.zshrc
source $FF_SHELL/ff-nav.zsh
source $FF_SHELL/ff-history.zsh
```

Source `ff-history.zsh` **after** fzf's `key-bindings.zsh` if you use both: fzf
claims `^R` too, and whichever binds last wins.

On [zsh-helix-mode](https://github.com/multirious/zsh-helix-mode), add its
keymap as well:

```zsh
bindkey -M hxins '^F' ff-nav-widget
bindkey -M hxins '^R' ff-history-widget
```

### bash

```bash
# ~/.bashrc
source "$FF_SHELL/ff-nav.bash"
source "$FF_SHELL/ff-history.bash"
```

These use `bind -x`, which runs the function in the current shell — that is what
lets `C-f`'s `cd` reach your prompt.

### fish

```fish
# ~/.config/fish/conf.d/ff.fish
source $FF_SHELL/ff-nav.fish
source $FF_SHELL/ff-history.fish
```

Re-source them if you change `fish_key_bindings` at runtime; fish rebuilds the
binding table and drops anything added outside it.

### nushell

```nu
# ~/.config/nushell/config.nu
source /path/to/share/ff/ff-nav.nu
source /path/to/share/ff/ff-history.nu
```

`source` needs a literal path in nushell — no variable. These append to
`$env.config.keybindings`, so they must come **after** the `$env.config`
assignment in your config.

### tmux

```tmux
# ~/.tmux.conf
source-file '/path/to/share/ff/ff.tmux'
```

Then `tmux source-file ~/.tmux.conf`. Use `source-file`, not `run` — `run`
executes a shell script, and this is a tmux config file, so `run` on it silently
binds nothing.

This binds `prefix + C-f` to *forward a
bare `C-f` to the pane*, so the shell widget is what actually runs — the same
key does the same thing whether or not you went through the prefix. The cost is
that a forwarded `C-f` reaches whatever is running when the pane is not at a
shell prompt.

If you would rather not wire up a shell widget at all, `shell/ff.tmux` carries a
commented `display-popup` alternative. Two things matter there:
`-d '#{pane_current_path}'`, or the popup opens in `$HOME` instead of where you
were; and `--fullscreen --preview-auto`, because a popup already owns its window
and an inline box would float in the middle of it.

## Default keys you are displacing

| Key | Was | Now |
|---|---|---|
| `C-f` | `forward-char` (zsh, bash, fish), `history-hint-complete` (nushell) | `ff-nav` |
| `C-r` | `reverse-search-history` (zsh, bash), history search (fish), history menu (nushell) | `ff` over history |

Each file says so in its header and keeps the `bind`/`bindkey` lines together at
the bottom, so moving a key is a one-line edit. `C-o` and `M-f` are both free in
a default install if you want `forward-char` back.

## ff in your own scripts

`ff` reads items on stdin and prints the pick on stdout, so a picker is one
pipe. Three things are worth knowing that `ff --help` does not spell out.

**A cancel is exit 130, not an empty pick.** Esc on an empty query, `C-c` and
`C-q` all print nothing and exit 130 — the same as fzf — so a script can tell
"the user backed out" from "the user picked an empty line":

```bash
sel=$(printf '%s\n' "$items" | ff --prompt 'pick> ') || exit 130
```

**`--filter` is the non-interactive mode.** It prints every match and exits, with
exit 1 when nothing matches, which makes it usable as a test:

```bash
git ls-files | ff --filter src/              # print matches, no TUI
if git ls-files | ff --filter wip >/dev/null; then echo "work in progress"; fi
```

**`--prompt` is how a picker says what it is for.** Worth setting on anything
that is not obviously a file list:

```bash
# Jump to a Go interface implementation, say:
sel=$(printf '%s\n' "$matches" | ff --prompt "impl of $TYPE> ") || exit 130
```

Note that `--prompt` is measured in `char`s rather than display columns, so a
double-width glyph shifts the query one column into its right half. Prefer a
single-width Nerd Font glyph over an emoji.

Size the box to the job with `--height-percentage 40` for a list that is mostly
scrollback (history, sessions) and let it size itself for a short list — by
default the box shrinks to fit its items.

## Optional recipes

These need something beyond `ff` installed, so they are documented rather than
shipped.

### tmux session picker with sesh

[sesh](https://github.com/joshmedeski/sesh) lists tmux sessions, zoxide
directories and configured projects; `ff` picks one.

```zsh
# zsh, Alt+s: pick a session from outside tmux
function sesh-sessions() {
  {
    exec </dev/tty
    exec <&1
    local session
    session=$(sesh list -t -c | ff --height-percentage 40 --prompt 'sesh> ')
    zle reset-prompt > /dev/null 2>&1 || true
    [[ -z "$session" ]] && return
    sesh connect "$session"
  }
}
zle -N sesh-sessions
bindkey -M emacs '\es' sesh-sessions
bindkey -M viins '\es' sesh-sessions
```

### tmux window picker with sesh

```tmux
bind-key W display-popup -w 60% -h 50% -E \
  "sesh window | ff --fullscreen --prompt 'window> '"
```

`--fullscreen` because the popup already owns its window — see the popup note
above.

## Optional tools

None of these are required; `ff-nav` finds them on its own and degrades to
something readable when they are missing.

| Tool | What you get |
|---|---|
| `bat` | syntax highlighting in file previews (without it, plain text with line numbers) |
| `chafa` or `viu` | images rendered in the preview pane instead of a one-line description |
| `pdftotext` or `mutool` | text out of PDFs and epubs |
| `pandoc` and friends | nicer text out of Word, spreadsheet and OpenDocument files |
| `nvim` / `vim` / `vi` / `nano`, or any `$EDITOR` | the editor that opens for text files |
| `xdg-open` (Linux), `open` (macOS, built in) | opening media, PDFs and archives |
| A Nerd Font | the per-type icons; without one, pass `--no-icons` |

Run `ff-nav --tools` to see which of these you have and which one each file type
would actually use. Every type has a fallback that needs nothing installed, so
none of this is required.

See [`ff-nav.md`](ff-nav.md) for the full preview cascades, how to override them
from `~/.config/ff-nav/preview.toml`, and how icons and the "cd here" fallback
chain work.
