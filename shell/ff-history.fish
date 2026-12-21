# ff history search for fish — C-r picks a past command with ff.
#
#   # ~/.config/fish/conf.d/ff-history.fish
#   source /path/to/share/ff/ff-history.fish
#
# Displaces fish's own history-search widget. The picked line is put on the
# command line for you to edit or run -- nothing is executed for you.
#
# Whatever is already on the command line is carried into the finder as its
# query, so `git comm` then C-r opens already filtered. Esc is two-stage from
# there: the first clears the query and shows all of history, the second exits
# and leaves the line exactly as you typed it.
#
# `--bottom` puts the query on the last row with history climbing above it, so
# Up walks back through time exactly the way a bare Up at the prompt does.
# `--highlight` colours each row as fish code -- command, flags, strings,
# variables, keywords -- at *draw* time, so the line you pick is still the plain
# text you typed. Drop the flag for plain rows.

function ff-history-widget --description 'Search shell history with ff'
    # `string collect --allow-empty` is load-bearing: a command substitution that
    # produces nothing expands to *zero* arguments in fish, so a bare
    # `--query (commandline)` on an empty line would leave --query to swallow the
    # next flag. This way an empty line passes one empty argument instead.
    set -l query (commandline | string collect --allow-empty)
    # fish's `history` already lists newest-first and deduplicates on store.
    #
    # No `</dev/tty` on ff here, unlike ff-nav.fish: that redirect would replace
    # the pipe this reads history from, and ff would exit with "Missing required
    # argument". ff reopens /dev/tty itself once piped stdin is consumed, which
    # is what keeps the keyboard working.
    set -l selected (history | ff --query $query --highlight fish --bottom --height-percentage 40 --prompt 'history> ')
    # A cancel (ff exits 130) prints nothing, which is the same "leave the line
    # alone" the exit code would have signalled -- so no special case.
    if test -n "$selected"
        commandline --replace -- $selected
    end
    commandline -f repaint
end

bind \cr ff-history-widget
bind -M insert \cr ff-history-widget
