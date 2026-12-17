# ff, start to finish: the box fits its items, typing filters, Esc clears,
# arrows move, and the selection lands on stdout once the box collapses.
Output docs/demo/ff-basic.gif
Require ff

Source docs/demo/common.tape

Type "ls | ff"
Sleep 400ms
Enter
Sleep 1.2s

# Seven items, seven rows plus the prompt line -- no reserved empty space.
Type@120ms "no"
Sleep 1.1s

# First Esc clears the query; it only exits on an empty one.
Escape
Sleep 900ms

Type@120ms "s"
Sleep 900ms
Down
Sleep 500ms
Down
Sleep 700ms
Enter
Sleep 2s
