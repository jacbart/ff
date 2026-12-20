# ff notes for fish — C-n browses your notes, or starts a new one.
#
#   # ~/.config/fish/conf.d/ff-notes.fish
#   source /path/to/share/ff/ff-notes.fish
#
# Displaces `down-or-search`, which walks both history and the pager, so this is
# the most intrusive of the three widgets: pick a different key below if you
# lean on that.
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

# A value from the environment is run as one command, with no word splitting,
# because that is what ff-nav does with it (it execs the string directly).
function __ff_note_editor
    for candidate in "$FF_NAV_EDITOR" "$VISUAL" "$EDITOR"
        if test -n (string trim -- "$candidate")
            echo -- $candidate
            return 0
        end
    end
    for candidate in nvim vim vi nano
        if command -q $candidate
            echo -- $candidate
            return 0
        end
    end
    return 1
end

# "Meeting with Sam!" -> "meeting-with-sam". `tr -cs` squeezes the runs of
# punctuation it replaces, so only the edges are left to trim.
function __ff_note_slug
    printf '%s' "$argv[1]" \
        | command tr '[:upper:]' '[:lower:]' \
        | command tr -cs '[:alnum:]' '-' \
        | command cut -c1-40 \
        | command sed -e 's/^-*//' -e 's/-*$//'
end

# Create (or reopen) a note and edit it. A plain function, not a widget, so it
# works as a command too: `ff-note design review`.
function ff-note --description 'Create or reopen a dated note and edit it'
    set -l dir (test -n "$NOTES_DIR"; and echo $NOTES_DIR; or echo $HOME/notes)
    set -l title (string join ' ' -- $argv)
    set -l stamp (command date +%Y-%m-%d-%H%M)
    set -l slug (__ff_note_slug "$title")
    set -l name $stamp
    test -n "$slug"; and set name "$stamp-$slug"
    set -l file $dir/$name.md
    command mkdir -p -- $dir; or return
    set -l heading (test -n "$title"; and echo $title; or echo $stamp)
    # Names are minute-granular, so the same title in the same minute lands on
    # the same file. Reopen it rather than clobber it or invent a suffix -- you
    # meant that note.
    if not test -e $file
        if test -r "$NOTES_TEMPLATE"
            # Substituted in one pipeline, straight into the file. Holding the
            # template in a variable instead would cost it its line breaks: a
            # command substitution splits on newlines, and `"$list"` joins the
            # pieces back with spaces.
            if not command cat -- $NOTES_TEMPLATE \
                    | string replace --all -- '{{title}}' "$heading" \
                    | string replace --all -- '{{date}}' (command date +%Y-%m-%d) \
                    | string replace --all -- '{{time}}' (command date +%H:%M) \
                    >$file
                return 1
            end
        else
            printf '# %s\n\n' "$heading" >$file; or return
        end
    end
    set -l editor (__ff_note_editor)
    or begin
        echo 'ff-note: no editor found. Set $EDITOR, or install nvim, vim, vi or nano.' >&2
        return 1
    end
    $editor $file
end

function ff-notes-widget --description 'Browse notes with ff-nav, or start a new one'
    set -l dir (test -n "$NOTES_DIR"; and echo $NOTES_DIR; or echo $HOME/notes)
    command mkdir -p -- $dir
    set -l typed (commandline | string trim)
    if test -n "$typed"
        # The line became the title, so take it off the command line -- left
        # there it would be a command waiting to run.
        commandline --replace ''
        ff-note $typed </dev/tty
    else
        set -l cdfile (command mktemp)
        FF_NAV_CD_FILE=$cdfile ff-nav $dir </dev/tty
        set -l picked (command cat $cdfile)
        command rm -f $cdfile
        # Picking "." in ff-nav means "cd here", and only this shell can do that.
        if test -n "$picked" -a -d "$picked"
            builtin cd -- $picked
        end
    end
    # The box -- and the editor -- draw over the prompt row, so repaint on every
    # path out, including a cancel, or the prompt stays erased.
    commandline -f repaint
end

# Bound for both the default (emacs) bindings and vi insert mode. Re-source this
# file if you switch `fish_key_bindings` at runtime; fish rebuilds the table.
bind \cn ff-notes-widget
bind -M insert \cn ff-notes-widget
