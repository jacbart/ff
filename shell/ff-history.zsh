# ff history search for zsh — C-r picks a past command with ff.
#
#   source /path/to/share/ff/ff-history.zsh
#
# Displaces `history-incremental-search-backward`. If you also use fzf's zsh
# integration, source this *after* it: fzf's key-bindings.zsh claims ^R too, and
# whichever binds last wins.
#
# Whatever is already on the command line is carried into the finder as its
# query, so `git comm` then ^R opens already filtered. Esc is two-stage from
# there: the first clears the query and shows all of history, the second exits
# and leaves the line exactly as you typed it.
#
# `--bottom` puts the query on the last row with history climbing above it, so
# Up walks back through time exactly the way a bare Up at the prompt does.
# `--highlight` colours each row as zsh code -- command, flags, strings,
# variables, keywords -- at *draw* time, so the line you pick is still the plain
# text you typed. Drop the flag for plain rows.

function ff-history-widget() {
  local selected
  # fc -rln lists newest first; awk drops repeats, keeping the newest copy.
  # An empty $BUFFER passes --query '', which is the same as not passing it.
  selected=$(fc -rln 1 | awk '!seen[$0]++' \
    | ff --query "$BUFFER" --highlight zsh --bottom --height-percentage 40 --prompt 'history> ')
  [[ -n $selected ]] && BUFFER=$selected && CURSOR=${#BUFFER}
  # The box is drawn over the prompt row, so reset-prompt has to run on every
  # path out or the prompt stays erased. That rules out returning early on ff's
  # exit 130 -- a cancel leaves `selected` empty anyway, which is the same
  # "leave BUFFER alone" the exit code would have signalled.
  zle reset-prompt
}

zle -N ff-history-widget
bindkey -M emacs '^R' ff-history-widget
bindkey -M viins '^R' ff-history-widget
bindkey -M vicmd '^R' ff-history-widget
