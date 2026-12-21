# ff / ff-nav bindings for tmux.
#
#   # ~/.tmux.conf
#   source-file '/path/to/share/ff/ff.tmux'
#
# then `tmux source-file ~/.tmux.conf`.
#
# prefix + C-f opens ff-nav in a popup. Keep both flags: without
# `-d '#{pane_current_path}'` the popup opens in $HOME rather than wherever you
# were, and `--fullscreen --preview-auto` because a popup already owns its
# window, so inline mode would leave the box floating in empty space.
#
# This is the *second* route to ff-nav, not the only one. The shell widgets bind
# a bare C-f themselves (ff-nav.zsh / .bash / .fish / .nu) and tmux never sees
# that key, so with one of them sourced you have both:
#
#   C-f at the prompt   inline in the pane   "." does a real cd
#   prefix + C-f        fullscreen popup     "." types `cd <dir>` into the pane
#
# They differ because a popup has no shell of its own to report "cd here" to, so
# ff-nav falls back to typing the command into the pane it was launched from.
# What that buys is a key that still works when the pane is *not* sitting at a
# shell prompt -- exactly where the forward below behaves badly.

unbind C-f
bind-key C-f display-popup -y 55% -h 75% -w 75% -E -d '#{pane_current_path}' \
  "ff-nav --fullscreen --preview-auto"

# To make prefix + C-f do the same thing a bare C-f does instead -- forward the
# key to the pane and let the shell widget run ff-nav inline, so "." is a real
# cd either way -- swap in this binding. It needs a widget sourced; with none,
# the key does nothing.
#
# unbind C-f
# bind-key C-f send-keys C-f

# prefix + C-n opens your notes in a popup too, and here the popup costs
# nothing: the "." entry's "cd here" is beside the point when you came to open a
# file, and a popup gives the editor a window of its own.
#
# There is deliberately no `-d` here, unlike the C-f binding above: tmux does not
# expand `$NOTES_DIR` in `-d`, so the directory rides along as ff-nav's argument
# inside `-E`, where the shell expands it. tmux also has to *have* the variable
# -- it inherits the environment the server was started with, so add
# `set-environment -g NOTES_DIR ~/notes` if the server predates it.
#
# The `mkdir -p` is load-bearing, and matches what ff-notes.zsh does: ff-nav
# exits 1 on a directory that is not there, which in a popup is a flicker and no
# readable error. First run of a fresh notes dir would hit that every time.
#
# A popup has no command line, so this half only browses. Creating a note from
# what you have typed is the shell widget's job (ff-notes.zsh / .bash / .fish /
# .nu); to route prefix + C-n there instead, swap the binding for:
#
#   bind-key C-n send-keys C-n
unbind C-n
bind-key C-n display-popup -y 55% -h 75% -w 75% -E \
  "d=\"\${NOTES_DIR:-\$HOME/notes}\"; mkdir -p -- \"\$d\" \
    && ff-nav --fullscreen --preview-auto \"\$d\""

# Let C-h/C-j/C-k/C-l fall through to ff and ff-nav instead of switching panes,
# so the finder keeps its own bindings while it is on screen. Drop this block if
# you do not use those keys for pane navigation.
#
# is_ff="ps -o state= -o comm= -t '#{pane_tty}' | grep -iqE '^[^TXZ ]+ +(\\S+\\/)?ff(-nav)?$'"
# bind-key -n 'C-h' if-shell "$is_ff" 'send-keys C-h' 'select-pane -L'
# bind-key -n 'C-j' if-shell "$is_ff" 'send-keys C-j' 'select-pane -D'
# bind-key -n 'C-k' if-shell "$is_ff" 'send-keys C-k' 'select-pane -U'
# bind-key -n 'C-l' if-shell "$is_ff" 'send-keys C-l' 'select-pane -R'
