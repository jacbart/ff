# ff-nav for nushell — C-f opens the fuzzy navigator inline, in this shell.
#
#   # ~/.config/nushell/config.nu
#   source /path/to/share/ff/ff-nav.nu
#
# Displaces `history-hint-complete`, nushell's default on C-f.
#
# This runs ff-nav *inline in the current pane*, never in a popup, and that is
# load-bearing rather than cosmetic: picking the "." entry means "cd here", and
# a process cannot change its parent's directory. ff-nav writes the path to
# $FF_NAV_CD_FILE for this shell to act on. A popup has no shell to report back
# to and falls back to typing `cd <dir>` into the pane instead.
#
# `--env` is what lets the `cd` below escape the command and reach your prompt;
# without it nushell scopes the directory change to this block and throws it
# away on return. That is also why the keybinding uses `executehostcommand`
# rather than `run_external` -- it has to run as a real command in this shell.

def --env ff-nav-widget [] {
    let cdfile = (mktemp)
    with-env { FF_NAV_CD_FILE: $cdfile } { ^ff-nav }
    let dir = (open --raw $cdfile | str trim)
    rm --force $cdfile
    if ($dir | is-not-empty) and ($dir | path exists) {
        cd $dir
    }
}

$env.config.keybindings = ($env.config.keybindings | append {
    name: ff_nav
    modifier: control
    keycode: char_f
    mode: [emacs vi_insert]
    event: { send: executehostcommand, cmd: "ff-nav-widget" }
})
