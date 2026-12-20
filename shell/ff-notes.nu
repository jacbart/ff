# ff notes for nushell — C-n browses your notes, or starts a new one.
#
#   # ~/.config/nushell/config.nu
#   source /path/to/share/ff/ff-notes.nu
#
# Displaces `menu-down`, nushell's default on C-n, so menus lose their downward
# key. Drop the `mode` entries or change `keycode` below if you want it back.
#
# One key, two jobs, decided by whether you have typed anything:
#
#   <C-n>              browse $NOTES_DIR with ff-nav
#   meeting<C-n>       create "<date>-<time>-meeting.md" and open your editor
#
# Environment:
#   NOTES_DIR       where notes live (default: ~/notes, created on demand)
#   NOTES_TEMPLATE  file to copy new notes from, with {{title}}, {{date}} and
#                   {{time}} substituted. Without it a new note is a single
#                   `# <title>` heading.
#
# The editor is resolved the way ff-nav resolves it -- $FF_NAV_EDITOR, $VISUAL,
# $EDITOR, then the first of nvim, vim, vi, nano on PATH -- so a note opens in
# the same program a file picked in ff-nav does.
#
# `--env` is what lets the `cd` below escape the command and reach your prompt,
# which is also why the keybinding uses `executehostcommand` rather than
# `run_external` -- it has to run as a real command in this shell.

# A value from the environment is run as one command, with no word splitting,
# because that is what ff-nav does with it (it execs the string directly).
def __ff-note-editor [] {
    for candidate in [$env.FF_NAV_EDITOR? $env.VISUAL? $env.EDITOR?] {
        let value = ($candidate | default "" | str trim)
        if ($value | is-not-empty) {
            return $value
        }
    }
    for candidate in [nvim vim vi nano] {
        if (which $candidate | is-not-empty) {
            return $candidate
        }
    }
    null
}

def __ff-notes-dir [] {
    $env.NOTES_DIR? | default ($env.HOME | path join notes)
}

# "Meeting with Sam!" -> "meeting-with-sam". The same `tr`/`cut`/`sed` pipeline
# the other three widgets use, so one title slugs to one filename whatever shell
# you are in -- and so this is not at the mercy of which `str` commands the
# installed nushell has.
def __ff-note-slug [title: string] {
    $title
    | ^tr '[:upper:]' '[:lower:]'
    | ^tr -cs '[:alnum:]' '-'
    | ^cut -c1-40
    | ^sed -e 's/^-*//' -e 's/-*$//'
    | str trim
}

# Create (or reopen) a note and edit it. A plain command, not a widget, so it
# works from the prompt too: `ff-note design review`.
def ff-note [...title: string] {
    let dir = (__ff-notes-dir)
    let joined = ($title | str join ' ')
    let stamp = (date now | format date '%Y-%m-%d-%H%M')
    let slug = (__ff-note-slug $joined)
    let name = (if ($slug | is-empty) { $stamp } else { $"($stamp)-($slug)" })
    let file = ($dir | path join $"($name).md")
    let heading = (if ($joined | is-empty) { $stamp } else { $joined })
    mkdir $dir
    # Names are minute-granular, so the same title in the same minute lands on
    # the same file. Reopen it rather than clobber it or invent a suffix -- you
    # meant that note.
    if not ($file | path exists) {
        let template = ($env.NOTES_TEMPLATE? | default "")
        if ($template | is-not-empty) and ($template | path exists) {
            open --raw $template
            | str replace --all '{{title}}' $heading
            | str replace --all '{{date}}' (date now | format date '%Y-%m-%d')
            | str replace --all '{{time}}' (date now | format date '%H:%M')
            | save --raw $file
        } else {
            $"# ($heading)\n\n" | save --raw $file
        }
    }
    let editor = (__ff-note-editor)
    if ($editor | is-empty) {
        print --stderr 'ff-note: no editor found. Set $EDITOR, or install nvim, vim, vi or nano.'
        return
    }
    ^$editor $file
}

def --env ff-notes-widget [] {
    let dir = (__ff-notes-dir)
    mkdir $dir
    let typed = (commandline | str trim)
    if ($typed | is-not-empty) {
        # The line became the title, so take it off the command line -- left
        # there it would be a command waiting to run.
        commandline edit --replace ""
        ff-note $typed
    } else {
        let cdfile = (mktemp)
        with-env { FF_NAV_CD_FILE: $cdfile } { ^ff-nav $dir }
        let picked = (open --raw $cdfile | str trim)
        rm --force $cdfile
        # Picking "." in ff-nav means "cd here", and only this shell can do that.
        if ($picked | is-not-empty) and ($picked | path exists) {
            cd $picked
        }
    }
}

$env.config.keybindings = ($env.config.keybindings | append {
    name: ff_notes
    modifier: control
    keycode: char_n
    mode: [emacs vi_insert]
    event: { send: executehostcommand, cmd: "ff-notes-widget" }
})
