# ff / ff-nav bindings for tmux.
#
#   # ~/.tmux.conf
#   source-file '/path/to/share/ff/ff.tmux'
#
# then `tmux source-file ~/.tmux.conf`.
#
# prefix + C-f forwards a bare C-f to the pane, so the *shell widget* handles it
# (see ff-nav.zsh / .bash / .fish / .nu). That indirection is deliberate: ff-nav
# runs inline in the pane because picking "." means "cd here", and only the
# shell in that pane can act on it. A display-popup has no shell of its own, so
# ff-nav falls back to typing `cd <dir>` into the pane instead.
#
# The cost is that a forwarded C-f reaches whatever is running when the pane is
# not sitting at a shell prompt.

unbind C-f
bind-key C-f send-keys C-f

# If you have not wired up a shell widget, use the self-contained popup instead
# of the forward above. Keep the `-d '#{pane_current_path}'`: without it popups
# open in $HOME rather than wherever you were. `--fullscreen --preview-auto`
# because a popup already owns its window, so inline mode would leave the box
# floating in empty space.
#
# unbind C-f
# bind-key C-f display-popup -y 55% -h 75% -w 75% -E -d '#{pane_current_path}' \
#   "ff-nav --fullscreen --preview-auto"

# prefix + C-n opens your notes in a popup. This one is *not* commented out,
# because a popup is a fine place for notes: the "." entry's "cd here" is beside
# the point when you came to open a file, and a popup gives the editor a window
# of its own.
#
# There is deliberately no `-d` here, unlike the C-f popup above: tmux does not
# expand `$NOTES_DIR` in `-d`, so the directory rides along as ff-nav's argument
# inside `-E`, where the shell expands it. tmux also has to *have* the variable
# -- it inherits the environment the server was started with, so add
# `set-environment -g NOTES_DIR ~/notes` if the server predates it.
#
# A popup has no command line, so this half only browses. Creating a note from
# what you have typed is the shell widget's job (ff-notes.zsh / .bash / .fish /
# .nu); to route prefix + C-n there instead, swap the binding for:
#
#   bind-key C-n send-keys C-n
unbind C-n
bind-key C-n display-popup -y 55% -h 75% -w 75% -E \
  "ff-nav --fullscreen --preview-auto \"\${NOTES_DIR:-\$HOME/notes}\""

# Let C-h/C-j/C-k/C-l fall through to ff and ff-nav instead of switching panes,
# so the finder keeps its own bindings while it is on screen. Drop this block if
# you do not use those keys for pane navigation.
#
# is_ff="ps -o state= -o comm= -t '#{pane_tty}' | grep -iqE '^[^TXZ ]+ +(\\S+\\/)?ff(-nav)?$'"
# bind-key -n 'C-h' if-shell "$is_ff" 'send-keys C-h' 'select-pane -L'
# bind-key -n 'C-j' if-shell "$is_ff" 'send-keys C-j' 'select-pane -D'
# bind-key -n 'C-k' if-shell "$is_ff" 'send-keys C-k' 'select-pane -U'
# bind-key -n 'C-l' if-shell "$is_ff" 'send-keys C-l' 'select-pane -R'
