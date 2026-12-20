# ff-nav for bash — C-f opens the fuzzy navigator inline, in this shell.
#
#   source /path/to/share/ff/ff-nav.bash
#
# Displaces `forward-char`, which readline also binds to C-f. Change the key by
# editing the `bind` lines at the bottom.
#
# This runs ff-nav *inline in the current pane*, never in a popup, and that is
# load-bearing rather than cosmetic: picking the "." entry means "cd here", and
# a process cannot change its parent's directory. ff-nav writes the path to
# $FF_NAV_CD_FILE for this shell to act on. A popup has no shell to report back
# to and falls back to typing `cd <dir>` into the pane instead.
#
# `bind -x` runs the function in *this* shell -- which is what makes the `cd`
# below reach your prompt -- and readline redraws the line when it returns.

__ff_nav_widget() {
  local cdfile dir
  cdfile=$(mktemp)
  FF_NAV_CD_FILE=$cdfile ff-nav </dev/tty
  dir=$(<"$cdfile")
  command rm -f "$cdfile"
  if [[ -n $dir && -d $dir ]]; then
    builtin cd -- "$dir" || return
  fi
}

bind -m emacs-standard -x '"\C-f": __ff_nav_widget'
bind -m vi-insert     -x '"\C-f": __ff_nav_widget'
bind -m vi-command    -x '"\C-f": __ff_nav_widget'
