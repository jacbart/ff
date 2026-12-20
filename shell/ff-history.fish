# ff history search for fish — C-r picks a past command with ff.
#
#   # ~/.config/fish/conf.d/ff-history.fish
#   source /path/to/share/ff/ff-history.fish
#
# Displaces fish's own history-search widget. The picked line is put on the
# command line for you to edit or run -- nothing is executed for you.

function ff-history-widget --description 'Search shell history with ff'
    # fish's `history` already lists newest-first and deduplicates on store.
    set -l selected (history | ff --height-percentage 40 --prompt 'history> ' </dev/tty)
    # A cancel (ff exits 130) prints nothing, which is the same "leave the line
    # alone" the exit code would have signalled -- so no special case.
    if test -n "$selected"
        commandline --replace -- $selected
    end
    commandline -f repaint
end

bind \cr ff-history-widget
bind -M insert \cr ff-history-widget
