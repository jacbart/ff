# ff-nav for fish — C-f opens the fuzzy navigator inline, in this shell.
#
#   # ~/.config/fish/conf.d/ff-nav.fish
#   source /path/to/share/ff/ff-nav.fish
#
# Displaces `forward-char` (which doubles as "accept the autosuggestion"), so
# pick a different key below if you lean on that.
#
# This runs ff-nav *inline in the current pane*, never in a popup, and that is
# load-bearing rather than cosmetic: picking the "." entry means "cd here", and
# a process cannot change its parent's directory. ff-nav writes the path to
# $FF_NAV_CD_FILE for this shell to act on. A popup has no shell to report back
# to and falls back to typing `cd <dir>` into the pane instead.

function ff-nav-widget --description 'Fuzzy-navigate with ff-nav, cd on "."'
    set -l cdfile (mktemp)
    FF_NAV_CD_FILE=$cdfile ff-nav </dev/tty
    set -l dir (cat $cdfile)
    command rm -f $cdfile
    if test -n "$dir" -a -d "$dir"
        builtin cd -- $dir
    end
    # The box is drawn over the prompt row, so repaint on every path out --
    # including a cancel -- or the prompt stays erased.
    commandline -f repaint
end

# Bound for both the default (emacs) bindings and vi insert mode. Re-source this
# file if you switch `fish_key_bindings` at runtime; fish rebuilds the table.
bind \cf ff-nav-widget
bind -M insert \cf ff-nav-widget
