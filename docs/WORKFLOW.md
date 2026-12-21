# Using ff and ff-nav in a workflow

`ff` and `ff-nav` are two binaries that do one thing each. This page is about
what they look like once they are wired into a shell: three keys you press
without thinking, and a way to build pickers of your own.

If you only want the reference for a flag or an environment variable, that lives
in [`README.md`](../README.md) (`ff`) and [`ff-nav.md`](ff-nav.md) (`ff-nav`).

## The three keys

| Key | What it does |
|---|---|
| `C-f` | Fuzzy-navigate from the current directory. Enter descends, `.` cds your shell there, a file opens in your editor or the system opener. |
| `C-r` | Fuzzy-search shell history, starting from whatever you had already typed. The query sits at the bottom with history above it, so `Up` walks back through time, and each row is syntax-highlighted for your shell. The picked command lands on the command line, ready to edit or run. |
| `C-n` | Notes. An empty command line browses `$NOTES_DIR`; anything you have typed becomes the title of a new dated `.md` file, opened in your editor. |

All three widgets run **inline in the pane you are already in** — the box is
drawn over a few rows above the prompt and then cleaned up, so nothing takes
over the screen and nothing has to be torn down.

For `C-f` that is load-bearing rather than cosmetic. Picking the `.` entry means
"cd here", and a process cannot change its parent's directory. `ff-nav` writes
the path to `$FF_NAV_CD_FILE` and the shell widget reads it back and cds.

The tmux bindings add a *second* route to `ff-nav` on `prefix + C-f`, and that
one is a popup. Both can be live at once, because the widget binds a bare `C-f`
that tmux never sees:

| Key | Runs | Picking `.` |
|---|---|---|
| `C-f` at the prompt | inline in the pane | a real `cd` |
| `prefix + C-f` | fullscreen popup | types `cd <dir>` into the pane |

A popup has no shell of its own to report to, so from one `ff-nav` falls back to
typing the command — which works, but leaves it in your history and cannot be
undone by a cancel. What it buys is a key that still works when the pane is not
sitting at a shell prompt.

The ready-made widgets are in [`shell/`](../shell/):

```
shell/ff-nav.zsh    shell/ff-history.zsh    shell/ff-notes.zsh
shell/ff-nav.bash   shell/ff-history.bash   shell/ff-notes.bash
shell/ff-nav.fish   shell/ff-history.fish   shell/ff-notes.fish
shell/ff-nav.nu     shell/ff-history.nu     shell/ff-notes.nu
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
source $FF_SHELL/ff-notes.zsh
```

Source `ff-history.zsh` **after** fzf's `key-bindings.zsh` if you use both: fzf
claims `^R` too, and whichever binds last wins.

On [zsh-helix-mode](https://github.com/multirious/zsh-helix-mode), add its
keymap as well:

```zsh
bindkey -M hxins '^F' ff-nav-widget
bindkey -M hxins '^R' ff-history-widget
bindkey -M hxins '^N' ff-notes-widget
```

Not optional there: zsh-helix-mode points `main` at its own keymap, so the
`bindkey -M emacs` lines inside the widget files land somewhere nothing reads
and the keys appear to do nothing.

### bash

```bash
# ~/.bashrc
source "$FF_SHELL/ff-nav.bash"
source "$FF_SHELL/ff-history.bash"
source "$FF_SHELL/ff-notes.bash"
```

These use `bind -x`, which runs the function in the current shell — that is what
lets `C-f`'s `cd` reach your prompt.

### fish

```fish
# ~/.config/fish/conf.d/ff.fish
source $FF_SHELL/ff-nav.fish
source $FF_SHELL/ff-history.fish
source $FF_SHELL/ff-notes.fish
```

Re-source them if you change `fish_key_bindings` at runtime; fish rebuilds the
binding table and drops anything added outside it.

### nushell

```nu
# ~/.config/nushell/config.nu
source /path/to/share/ff/ff-nav.nu
source /path/to/share/ff/ff-history.nu
source /path/to/share/ff/ff-notes.nu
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

This binds `prefix + C-f` to a `display-popup` running
`ff-nav --fullscreen --preview-auto`. Two flags there are load-bearing:
`-d '#{pane_current_path}'`, or the popup opens in `$HOME` instead of where you
were; and `--fullscreen`, because a popup already owns its window and an inline
box would float in the middle of it. Picking `.` types `cd <dir>` into the pane
rather than cd-ing — see the table above.

If you would rather `prefix + C-f` do exactly what a bare `C-f` does, so `.` is a
real `cd` either way, `shell/ff.tmux` carries a commented
`bind-key C-f send-keys C-f` that forwards the key to the pane for the shell
widget to handle. That needs a widget sourced, and a forwarded `C-f` reaches
whatever is running when the pane is not at a shell prompt.

It also binds `prefix + C-n` to a notes popup, where a popup costs nothing: the
`.`-means-cd problem does not apply when you came to open a file, and a popup
gives your editor a window of its own. tmux has to know where the notes are,
though — it inherits the environment the server started with, so an unset
`$NOTES_DIR` there means the popup falls back to `~/notes` even when your shell
knows better; `set-environment -g NOTES_DIR ~/notes` fixes a server that
predates the variable. Like the shell widget, the popup `mkdir -p`s the
directory first — `ff-nav` exits 1 on a directory that is not there, and in a
popup that is a flicker with no readable error. The popup only browses; creating
a note from what you have typed needs a command line, which a popup does not
have.

## Notes

`C-n` is one key with two jobs, and which one you get depends on whether you
have typed anything:

```
❯ <C-n>                 browse $NOTES_DIR with ff-nav
❯ meeting with sam<C-n> create 2026-12-19-2203-meeting-with-sam.md and edit it
```

The typed line becomes both the title inside the file and the slug in its name
(lowercased, punctuation collapsed to `-`, cut at 40 characters). It is taken
off the command line on the way — it was a title, not a command.

| Variable | Meaning |
|---|---|
| `NOTES_DIR` | where notes live. Default `~/notes`, created on demand |
| `NOTES_TEMPLATE` | a file to copy new notes from, with `{{title}}`, `{{date}}` and `{{time}}` substituted. Without it a new note is a single `# <title>` heading |

The editor is resolved exactly as `ff-nav` resolves it — `$FF_NAV_EDITOR`,
`$VISUAL`, `$EDITOR`, then the first of `nvim`, `vim`, `vi`, `nano` on `PATH` —
so a note opens in the same program a file picked from `C-f` does.

Names are minute-granular, so the same title in the same minute lands on the
same file. That reopens it rather than clobbering it or inventing a suffix —
pressing `C-n` twice on the same thought is not a request for two notes.

Each file also defines `ff-note` as a plain command, so the same thing works
without the keypress and from scripts:

```sh
ff-note design review          # -> $NOTES_DIR/2026-12-19-2203-design-review.md
ff-note                        # -> $NOTES_DIR/2026-12-19-2203.md
```

## Default keys you are displacing

| Key | Was | Now |
|---|---|---|
| `C-f` | `forward-char` (zsh, bash, fish), `history-hint-complete` (nushell) | `ff-nav` |
| `C-r` | `reverse-search-history` (zsh, bash), history search (fish), history menu (nushell) | `ff` over history |
| `C-n` | `down-line-or-history` (zsh), `next-history` (bash), `down-or-search` (fish), `menu-down` (nushell) | notes |

Each file says so in its header and keeps the `bind`/`bindkey` lines together at
the bottom, so moving a key is a one-line edit. `C-o` and `M-f` are both free in
a default install if you want `forward-char` back.

`C-n` is the one to think about before sourcing: it is also the key that walks
menu selections and autosuggestions, so if you pick through completions with it,
rebind the notes widget rather than live with the loss.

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

None of these are required: `ff-nav` finds them on its own and degrades to
something readable when they are missing. `ff-nav --tools` prints which of them
you have and which one each file type would actually use.

The one worth installing first is a **Nerd Font**, for the per-type icons —
without one, pass `--no-icons`. After that it depends on what you open: `bat`
for syntax highlighting, `chafa` or `viu` for images, `pdftotext` or `mutool`
for PDFs and epubs.

[`ff-nav.md`](ff-nav.md#optional-tools) has the full table, the preview
cascades behind it, how to override them from `~/.config/ff-nav/preview.toml`,
and how the "cd here" fallback chain works.
