# ff notes for bash — C-n browses your notes, or starts a new one.
#
#   source /path/to/share/ff/ff-notes.bash
#
# Displaces `next-history`, which readline also binds to C-n. Change the key by
# editing the `bind` lines at the bottom.
#
# One key, two jobs, decided by whether you have typed anything:
#
#   <C-n>              browse $NOTES_DIR with ff-nav
#   meeting<C-n>       create "<date>-<time>-meeting.md" and open your editor
#
# Environment:
#   NOTES_DIR       where notes live (default: ~/notes, created on demand)
#   NOTES_TEMPLATE  file to copy new notes from, with {{title}}, {{date}} and
#                   {{time}} substituted. Without it a new note is a single
#                   `# <title>` heading.
#
# The editor is resolved the way ff-nav resolves it -- $FF_NAV_EDITOR, $VISUAL,
# $EDITOR, then the first of nvim, vim, vi, nano on PATH -- so a note opens in
# the same program a file picked in ff-nav does.
#
# `bind -x` runs the function in *this* shell, which is what lets the `cd` below
# reach your prompt, and readline redraws the line when it returns.

# A value from the environment is run as one command, with no word splitting,
# because that is what ff-nav does with it (it execs the string directly).
__ff_note_editor() {
  local candidate
  for candidate in "$FF_NAV_EDITOR" "$VISUAL" "$EDITOR"; do
    if [[ -n ${candidate// /} ]]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  for candidate in nvim vim vi nano; do
    if command -v "$candidate" >/dev/null 2>&1; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  return 1
}

# "Meeting with Sam!" -> "meeting-with-sam". `tr -cs` squeezes the runs of
# punctuation it replaces, so only the edges are left to trim.
__ff_note_slug() {
  printf '%s' "$1" \
    | command tr '[:upper:]' '[:lower:]' \
    | command tr -cs '[:alnum:]' '-' \
    | command cut -c1-40 \
    | command sed -e 's/^-*//' -e 's/-*$//'
}

# Create (or reopen) a note and edit it. A plain function, not a widget, so it
# works as a command too: `ff-note design review`.
ff-note() {
  local dir=${NOTES_DIR:-$HOME/notes}
  local title=$*
  local stamp slug file editor body
  stamp=$(command date +%Y-%m-%d-%H%M)
  slug=$(__ff_note_slug "$title")
  file=$dir/$stamp${slug:+-$slug}.md
  command mkdir -p -- "$dir" || return
  # Names are minute-granular, so the same title in the same minute lands on the
  # same file. Reopen it rather than clobber it or invent a suffix -- you meant
  # that note.
  if [[ ! -e $file ]]; then
    if [[ -r ${NOTES_TEMPLATE-} ]]; then
      body=$(<"$NOTES_TEMPLATE")
      body=${body//\{\{title\}\}/${title:-$stamp}}
      body=${body//\{\{date\}\}/$(command date +%Y-%m-%d)}
      body=${body//\{\{time\}\}/$(command date +%H:%M)}
      printf '%s\n' "$body" > "$file" || return
    else
      printf '# %s\n\n' "${title:-$stamp}" > "$file" || return
    fi
  fi
  editor=$(__ff_note_editor) || {
    printf 'ff-note: no editor found. Set $EDITOR, or install nvim, vim, vi or nano.\n' >&2
    return 1
  }
  "$editor" "$file"
}

__ff_notes_widget() {
  local dir=${NOTES_DIR:-$HOME/notes}
  local title cdfile picked
  command mkdir -p -- "$dir"
  if [[ -n ${READLINE_LINE// /} ]]; then
    # The line became the title, so take it off the command line -- left there
    # it would be a command waiting to run.
    title=$READLINE_LINE
    READLINE_LINE=
    READLINE_POINT=0
    ff-note "$title" </dev/tty
  else
    cdfile=$(command mktemp)
    FF_NAV_CD_FILE=$cdfile ff-nav "$dir" </dev/tty
    picked=$(<"$cdfile")
    command rm -f "$cdfile"
    # Picking "." in ff-nav means "cd here", and only this shell can do that.
    if [[ -n $picked && -d $picked ]]; then
      builtin cd -- "$picked" || return
    fi
  fi
}

bind -m emacs-standard -x '"\C-n": __ff_notes_widget'
bind -m vi-insert     -x '"\C-n": __ff_notes_widget'
bind -m vi-command    -x '"\C-n": __ff_notes_widget'
