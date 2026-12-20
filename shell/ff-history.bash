# ff history search for bash — C-r picks a past command with ff.
#
#   source /path/to/share/ff/ff-history.bash
#
# Displaces `reverse-search-history`. If you also use fzf's bash integration,
# source this *after* it: fzf claims C-r too, and whichever binds last wins.
#
# The picked line is written straight into readline's buffer through
# $READLINE_LINE, so it lands on the command line for you to edit or run --
# nothing is executed for you.

__ff_history_widget() {
  local selected
  # `fc -lnr 1` lists the whole history newest-first with no entry numbers;
  # sed strips fc's leading indent and awk drops repeats, keeping the newest.
  selected=$(fc -lnr 1 \
    | command sed -E 's/^[[:space:]]+//' \
    | command awk '!seen[$0]++' \
    | ff --height-percentage 40 --prompt 'history> ' </dev/tty)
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
