# ff-nav for zsh — C-f opens the fuzzy navigator inline, in this shell.
#
#   source /path/to/share/ff/ff-nav.zsh
#
# Displaces `forward-char`, which is also bound to C-f by default. Drop
# whichever `bindkey` line below covers a keymap you would rather leave alone,
# or rebind: `bindkey -M emacs '^O' ff-nav-widget`.
#
# This runs ff-nav *inline in the current pane*, never in a popup, and that is
# load-bearing rather than cosmetic: picking the "." entry means "cd here", and
# a process cannot change its parent's directory. ff-nav writes the path to
# $FF_NAV_CD_FILE for this shell to act on. A popup has no shell to report back
# to and falls back to typing `cd <dir>` into the pane instead.

function ff-nav-widget() {
  local cdfile dir
  cdfile=$(mktemp)
  {
    # The widget runs with zle holding the terminal; hand ff-nav a real one.
    exec </dev/tty
    FF_NAV_CD_FILE=$cdfile ff-nav
  }
  dir=$(<"$cdfile")
  command rm -f "$cdfile"
  [[ -n $dir && -d $dir ]] && builtin cd -- "$dir"
  # The box is drawn over the prompt row, so the prompt stays erased unless
  # this runs on every path out -- including a cancel.
  zle reset-prompt
}

zle -N ff-nav-widget
bindkey -M emacs '^F' ff-nav-widget
bindkey -M viins '^F' ff-nav-widget
bindkey -M vicmd '^F' ff-nav-widget
