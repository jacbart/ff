# ff-nav: one process for the whole walk. Picking a directory swaps the item
# list in place, and what happens to a file depends on what the file is.
Output docs/demo/ff-nav.gif
Require ff-nav
Require bat

Source docs/demo/common.tape

Type "ff-nav"
Sleep 400ms
Enter
Sleep 1.4s

# Filtering works at every level, so descending does not mean arrowing.
Type@120ms "src"
Sleep 800ms
Enter
Sleep 1.1s

# Each directory gets a fresh list, so the preview is toggled where it pays:
# bat renders whatever the cursor is on.
Ctrl+P
Sleep 1.3s
Down
Sleep 1.2s
Down
Sleep 1.2s

# ".." is just another entry.
Type@120ms ".."
Sleep 700ms
Enter
Sleep 1.1s

# An executable asks first instead of guessing.
Type@120ms "build"
Sleep 700ms
Enter
Sleep 1.4s
Type "c"
Sleep 2s
