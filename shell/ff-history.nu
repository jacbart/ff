# ff history search for nushell — C-r picks a past command with ff.
#
#   # ~/.config/nushell/config.nu
#   source /path/to/share/ff/ff-history.nu
#
# Displaces nushell's own history *menu*. The picked line is put on the command
# line for you to edit or run -- nothing is executed for you.
#
# Whatever is already on the command line is carried into the finder as its
# query, so `git comm` then C-r opens already filtered. Esc is two-stage from
# there: the first clears the query and shows all of history, the second exits
# and leaves the line exactly as you typed it.
#
# `--bottom` puts the query on the last row with history climbing above it, so
# Up walks back through time exactly the way a bare Up at the prompt does.
# `--highlight` colours each row as nu code -- command, flags, strings,
# variables, keywords -- at *draw* time, so the line you pick is still the plain
# text you typed. Drop the flag for plain rows.

def ff-history-widget [] {
    # `try` is not decoration: ff exits 130 when you cancel, and nushell turns a
    # non-zero exit from an external command into an error. `complete` would
    # catch it too, but it also captures stderr -- which is where ff draws its
    # entire UI -- so the box would never appear.
    # An empty command line is an empty string, which `--query` treats as "no
    # query" -- so this needs no branch.
    let typed = (commandline)
    let selected = (try {
        history
        | get command
        | reverse          # newest first
        | uniq             # keeps the first seen, i.e. the newest copy
        | to text
        | ^ff --query $typed --highlight nu --bottom --height-percentage 40 --prompt 'history> '
        | str trim
    } catch { "" })

    if ($selected | is-not-empty) {
        commandline edit --replace $selected
    }
}

$env.config.keybindings = ($env.config.keybindings | append {
    name: ff_history
    modifier: control
    keycode: char_r
    mode: [emacs vi_insert]
    event: { send: executehostcommand, cmd: "ff-history-widget" }
})
