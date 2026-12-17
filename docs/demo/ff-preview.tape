# Preview rules: bat handles .rs, `auto` picks something sensible for anything
# else. The pane starts hidden -- Ctrl+P reveals it, Ctrl+F gives it the whole
# terminal, Right focuses it, Ctrl+D scrolls it.
Output docs/demo/ff-preview.gif
Require ff
Require bat

Source docs/demo/common.tape

# Piped paths rather than `ff src/`: a directory input lists bare basenames, so
# the preview command would run `bat 'main.rs'` from the wrong directory.
Type "ls src/* docs/* | ff -p 'bat {rs}' -p auto"
Sleep 500ms
Enter
Sleep 1.3s

Ctrl+P
Sleep 1.4s

# First item is the .md, which no rule claims -- `auto` falls back to cat.
Down
Sleep 1.2s
Down
Sleep 1.2s

# Ctrl+F hands the pane the whole terminal.
Ctrl+F
Sleep 1.5s

# Focus the pane and scroll it half a page at a time.
Right
Sleep 700ms
Ctrl+D
Sleep 1s
Ctrl+D
Sleep 1s
Left
Sleep 600ms

# ...and gives the scrollback back.
Ctrl+F
Sleep 1.3s
Enter
Sleep 1.8s
