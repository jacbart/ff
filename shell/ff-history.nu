# ff history search for nushell — C-r picks a past command with ff.
#
#   # ~/.config/nushell/config.nu
#   source /path/to/share/ff/ff-history.nu
#
# Displaces nushell's own history *menu*. The picked line is put on the command
# line for you to edit or run -- nothing is executed for you.

def ff-history-widget [] {
    # `try` is not decoration: ff exits 130 when you cancel, and nushell turns a
    # non-zero exit from an external command into an error. `complete` would
    # catch it too, but it also captures stderr -- which is where ff draws its
    # entire UI -- so the box would never appear.
    let selected = (try {
        history
        | get command
        | reverse          # newest first
        | uniq             # keeps the first seen, i.e. the newest copy
        | to text
        | ^ff --height-percentage 40 --prompt 'history> '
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
