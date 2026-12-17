# Two ways to take more than one answer out of ff: -m with Tab, and --filter,
# which skips the TUI altogether and exits 1 when nothing matches.
Output docs/demo/ff-filter.gif
Require ff

Source docs/demo/common.tape

Type "ls src/* | ff -m"
Sleep 400ms
Enter
Sleep 1.2s

Tab
Sleep 400ms
Down
Sleep 300ms
Tab
Sleep 400ms
Down
Down
Sleep 300ms
Tab
Sleep 700ms
Enter
Sleep 1.6s

# No TUI, no TTY needed: just the matches, for scripts and pipelines.
Type "ls src/* | ff --filter tui"
Sleep 300ms
Enter
Sleep 1.5s

Type "ls src/* | ff --filter zzz; echo exit=$?"
Sleep 300ms
Enter
Sleep 2s
