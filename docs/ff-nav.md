# ff-nav

A fuzzy file browser for the terminal. Type to filter, Enter to descend, and
`ff-nav` figures out what to do with whatever you land on.

It's a second binary next to `ff` rather than a flag on it, so `ff` stays small
and pays for none of this.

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

## Optional tools

`ff-nav` works with nothing but itself installed. These sharpen the preview
pane, and it finds them on its own — `ff-nav --tools` prints which of them you
have and which one each file type would use.

| Tool | What you get |
|---|---|
| `bat` | syntax highlighting in file previews (without it, plain text with line numbers) |
| `chafa` or `viu` | images rendered in the preview pane instead of a one-line description |
| `pdftotext` (poppler) or `mutool` (mupdf) | text out of PDFs; `mutool` also reads epub |
| `pdftoppm` + a renderer | page one of a *scanned* PDF, drawn as a picture |
| `pandoc`, `docx2txt`, `odt2txt`, `catdoc` | nicer text out of Word and OpenDocument files than the built-in extractor manages |
| `xlsx2csv`, `ssconvert`, `in2csv` | a spreadsheet as rows rather than as its string table |
| `glow` or `mdcat` | rendered Markdown instead of highlighted source |
| `csvlook` or `column` | CSV and TSV lined up in columns |
| `mediainfo` or `ffprobe` | codec, duration and bitrate for audio and video |
| `hexyl` or `xxd` | a prettier hex dump than the built-in one |
| `unzip`, `tar`, `7z`, `unrar` | archive contents listed |
| `nvim` / `vim` / `vi` / `nano`, or any `$EDITOR` | the editor that opens for text files |
| `xdg-open` (Linux), `open` (macOS, built in) | opening media, PDFs, archives |

None of it is required. Everything has a built-in fallback that needs nothing
installed, and the only one with a dependency at all — document text, which
shells out to `unzip` — needs the one extractor that is on every Unix including
macOS. See [Previews](#previews).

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
| `--tools` | List the preview tools per file type: which are installed, and which one would run |
| `-h`, `--help` | Usage |
| `-V`, `--version` | Version |

| You pick | What happens |
|---|---|
| a directory | descends into it |
| `..` | goes up |
| `.` | "cd here" — quits and `cd`s the shell or pane you came from |
| a text file | opens in `$EDITOR` |
| an empty file | opens in `$EDITOR` too -- there is nothing to sniff, and the opener would be the wrong guess |
| an executable file | asks first: `[e]xecute / [o]pen in editor / [c]ancel` |
| anything else | hands it to the system opener, and offers your editor if nothing can open it |

Arrow keys move, Enter picks, Esc, Ctrl+C or Ctrl+Q quits. `C-p` shows and hides the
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
magenta, archives red, documents yellow, everything else left alone in the
terminal's own foreground. Directories show `-` instead of a size, since the number you'd get is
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
icons and colors as the main list. Everything else goes through a **cascade**:
an ordered list of commands for that file type, of which the first one that is
installed *and* produces output wins. If none does, a built-in fallback that
needs nothing installed has the last word.

`ff-nav --tools` is the readout:

```
$ ff-nav --tools
pdf            pdftotext ✓  mutool ✓  pdftoppm+chafa ✓   -> pdftotext
docx           pandoc ✗  docx2txt ✗                      -> built-in (unzip)
markdown       glow ✗  mdcat ✗  bat ✓                    -> bat
binary         hexyl ✗  xxd ✗                            -> built-in (hex dump)
```

### What runs for what

| File type | Tried, in order | If none of them is there |
|---|---|---|
| text, code | `bat` | plain text with line numbers |
| markdown | `glow`, `mdcat`, `bat` | plain text with line numbers |
| json | `bat`, `jq` | plain text with line numbers |
| csv, tsv | `csvlook`, `column`, `bat` | plain text with line numbers |
| pdf | `pdftotext`, `mutool`, then page one as a picture | `pdf file, 2.4M` |
| docx | `pandoc`, `docx2txt` | the document's own text, via `unzip` |
| doc, rtf | `catdoc`; `unrtf`, `pandoc` | `doc file, 84K` |
| xlsx | `xlsx2csv`, `ssconvert`, `in2csv` | sheet names and the string table, via `unzip` |
| xls | `xls2csv` | `xls file, 22K` |
| pptx | — | the slides' own text, via `unzip` |
| ppt | `catppt` | `ppt file, 1.1M` |
| odt, ods, odp | `odt2txt`, `pandoc` | the document's own text, via `unzip` |
| epub | `mutool`, `pandoc` | `epub file, 812K` |
| zip, tar, 7z, rar | `unzip -l`, `tar -tvf`, `7z l`, `unrar l` | `zip file, 4.3M` |
| audio, video | `mediainfo`, `ffprobe` | `mkv file, 1.2G` |
| sqlite | `sqlite3 .schema` | `db file, 96K` |
| images | `chafa`, `viu` | `png file, 240K` |
| anything binary | `hexyl`, `xxd` | a built-in hex dump |

A few notes on the choices:

- **Everything is page- or row-limited.** A 600-page book costs the same as a
  one-pager. `ff` runs a preview on every cursor move and kills it after five
  seconds; `ff-nav` gives each command 1.5 of those before moving on, so a
  wedged converter costs you a pause rather than a blank pane. That is also why
  `libreoffice --convert-to` is not in any cascade: its cold start alone would
  eat the budget.
- **Documents work with nothing installed.** The zipped formats — docx, xlsx,
  pptx, odt, ods, odp — are zip containers full of XML, so the fallback reads
  the relevant part with `unzip -p` and pulls the words out of it. It is not as
  good as `pandoc`, and a spreadsheet comes out as its sheet names and string
  table rather than a grid, but it is there on a bare machine. The pre-XML
  formats (`.doc`, `.xls`, `.ppt`) are not containers, so they genuinely need
  `catdoc` or a sibling.
- **A scanned PDF falls through to a picture.** It has no text layer, so every
  extractor succeeds and returns whitespace; `ff-nav` treats that as a miss and
  renders page one with `pdftoppm` instead.
- **Image renderers have to draw with text and ANSI colors.** The pane parses
  what it gets into its own cell buffer, so the kitty and iTerm2 graphics
  protocols arrive as stripped noise rather than a picture. `chafa`'s symbol
  mode and `viu`'s half-blocks are what work here. Size is worked out from the
  terminal, assuming the pane is roughly half of it.

### Changing what runs

Write a `~/.config/ff-nav/preview.toml`:

```toml
[pdf]
cmds = ["pdftotext -l 3 -layout {} -"]

[docx]
cmds = ["pandoc -t plain {}"]

[log]
cmds = ["tail -n {lines} {} | bat --color=always -l log"]
```

A section is keyed by extension and **replaces** the built-in cascade for it;
its commands are tried in order. If they all miss, the built-in fallback still
runs, so a command with a typo in it degrades the preview rather than blanking
it. A file that does not parse is reported on the first line of the pane, with
the line number, and the built-ins are used.

| Placeholder | Expands to |
|---|---|
| `{}` | the file, quoted for the shell. Without it the path is appended. |
| `{cols}`, `{rows}` | the preview pane's width and height |
| `{lines}` | how many lines of a file to show (200) |

Each command runs through `sh -c`, so pipes and redirections work. Output is
captured rather than streamed, which is what lets a failure fall through to the
next command without leaving half a render in the pane, and each one runs in its
own process group so a wedged pipeline is killed whole rather than orphaned.

[`preview.example.toml`](preview.example.toml) is the whole built-in table
written out, ready to copy and edit. `$FF_NAV_CONFIG` points somewhere else;
`$FF_NAV_IMAGE_CMD` still overrides images specifically, and still wins over
the config file.

## Shell integration

Ready-made widgets for zsh, bash, fish, nushell and tmux live in
[`shell/`](../shell/); [`WORKFLOW.md`](WORKFLOW.md) covers how to source them and
which default keys they displace.

The one thing worth knowing before you wire anything up: *where* `ff-nav` runs
decides what picking `.` can do. Run inline in the pane — what the shell widgets
do — there is a shell there to act on "cd here", so you get a real `cd`. A popup
has no shell of its own, so `ff-nav` falls back to typing `cd <dir>` into the
pane it was launched from. Both are supported, and the shipped tmux config uses
each once: a popup on `prefix + C-f`, the widget's inline route on a bare `C-f`.

## How "cd here" reaches the caller

A process can't change its parent's directory, so picking `.` reports the path
back out instead, using the first channel that's available:

1. `$FF_NAV_CD_FILE` — writes the path to that file. This is what the shell
   widgets rely on: each makes a temp file, then `cd`s to whatever shows up in it.
2. Inside tmux — `tmux send-keys` types `cd <dir>` into the calling pane. A
   `display-popup` has no pane of its own, so an untargeted `send-keys` lands on
   the pane the popup came from.
3. Otherwise — prints the path to stdout.

## Environment

| Variable | Effect |
|---|---|
| `FF_NAV_EDITOR` | editor for text files; falls back to `$VISUAL`, `$EDITOR`, then the first of `nvim`, `vim`, `vi`, `nano` found on `PATH` |
| `FF_NAV_OPENER` | system opener; falls back to `xdg-open`, then `/usr/bin/open` |
| `FF_NAV_CD_FILE` | file to write the "cd here" path into (see above) |
| `FF_NAV_ICONS` | `0`, `false` or `no` turns icons off, same as `--no-icons` |
| `FF_NAV_SORT` | `bytes` restores plain byte-order sorting; the default is natural and case-insensitive (`file2` before `file10`, `apple` before `Zebra`) |
| `FF_NAV_STAT` | `0`, `false` or `no` turns the size/time column off |
| `FF_NAV_FULLSCREEN` | `1`, `true` or `yes` starts fullscreen, same as `--fullscreen` |
| `FF_NAV_PREVIEW` | `1`, `true` or `yes` starts with the pane open, same as `--preview-auto` |
| `FF_NAV_CONFIG` | preview command overrides (default: `~/.config/ff-nav/preview.toml`, or `$XDG_CONFIG_HOME/ff-nav/preview.toml`) |
| `FF_NAV_IMAGE_CMD` | command to render images with; the path is appended. Overrides the `chafa`/`viu` autodetection, and the config file |

## Implementation notes

Below here is for someone changing `ff-nav` rather than using it.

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
- A preview candidate is captured, not streamed, and judged on three things at
  once: it exited 0, it wrote something, and it finished inside 1.5 seconds. All
  three failures are the same event — a miss — which is what makes a cascade
  expressible as a list rather than a tree of special cases. The one exception
  is a PDF that extracts to pure whitespace, which is a scan, and is treated as
  a miss so the page-one render gets its turn.
- Each candidate runs in its own process group. `sh` forks for anything it
  cannot exec directly, so killing the shell alone leaves a pipeline's children
  running — still holding the write end of the pipe, which would block the
  reader past every deadline. Signalling the group is what makes the timeout
  mean anything.
- The zipped-document fallback shells to `unzip -p` and strips tags itself
  rather than taking a zip or XML dependency, and the `preview.toml` parser is
  hand-rolled for the same reason. Cargo features are per-package, not
  per-binary, so a crate added for `ff-nav` is linked into `bin/ff` too — see
  [`ARCHITECTURE.md` §7](ARCHITECTURE.md#7-size-budget).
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
