# ff history search for bash — C-r picks a past command with ff.
#
#   source /path/to/share/ff/ff-history.bash
#
# Displaces `reverse-search-history`. If you also use fzf's bash integration,
# source this *after* it: fzf claims C-r too, and whichever binds last wins.
#
# The picked line is written straight into readline's buffer through
# $READLINE_LINE, so it lands on the command line for you to edit or run --
# nothing is executed for you. That same buffer is carried *into* the finder as
# its query, so `git comm` then C-r opens already filtered. Esc is two-stage
# from there: the first clears the query and shows all of history, the second
# exits and leaves the line exactly as you typed it.
#
# `--bottom` puts the query on the last row with history climbing above it, so
# Up walks back through time exactly the way a bare Up at the prompt does.
# `--highlight` colours each row as bash code -- command, flags, strings,
# variables, keywords -- at *draw* time, so the line you pick is still the plain
# text you typed. Drop the flag for plain rows.

__ff_history_widget() {
  local selected
  # `fc -lnr 1` lists the whole history newest-first with no entry numbers;
  # sed strips fc's leading indent and awk drops repeats, keeping the newest.
  # An empty $READLINE_LINE passes --query '', same as not passing it at all.
  #
  # No `</dev/tty` on ff here, unlike ff-nav.bash: that redirect would replace
  # the pipe this reads history from, and ff would exit with "Missing required
  # argument". ff reopens /dev/tty itself once piped stdin is consumed, which is
  # what keeps the keyboard working.
  selected=$(fc -lnr 1 \
    | command sed -E 's/^[[:space:]]+//' \
    | command awk '!seen[$0]++' \
    | ff --query "$READLINE_LINE" --highlight bash --bottom --height-percentage 40 --prompt 'history> ')
  # A cancel (ff exits 130) leaves `selected` empty, which is the same "leave
  # the line alone" the exit code would have signalled -- so no special case.
  if [[ -n $selected ]]; then
    READLINE_LINE=$selected
    READLINE_POINT=${#READLINE_LINE}
  fi
}

bind -m emacs-standard -x '"\C-r": __ff_history_widget'
bind -m vi-insert     -x '"\C-r": __ff_history_widget'
bind -m vi-command    -x '"\C-r": __ff_history_widget'
