# ff-nav: one process for the whole walk. Rows carry an icon, a type color and a
# size/time column, picking a directory swaps the list in place, and the preview
# pane stays open as you move.
Output docs/demo/ff-nav.gif
Require ff-nav
Require bat

Source docs/demo/common.tape

Type "ff-nav"
Sleep 400ms
Enter
# Linger here: icons, colors and the right-aligned size/time are the whole point.
Sleep 2.2s

# The pane opens once and then stays open, including across directories.
Ctrl+P
Sleep 1.6s

# Filtering works at every level, so descending does not mean arrowing. The
# query only sees filenames -- none of the decoration is in the item text.
Type@120ms "src"
Sleep 800ms
Enter
Sleep 1.5s

# Still open, now previewing the directory we just walked into.
Down
Sleep 1.2s
Down
Sleep 1.2s

# ".." is just another entry, and the pane survives that too.
Type@120ms ".."
Sleep 700ms
Enter
Sleep 1.4s

# An executable asks first instead of guessing.
Type@120ms "build"
Sleep 700ms
Enter
Sleep 1.4s
Type "c"
Sleep 2s
