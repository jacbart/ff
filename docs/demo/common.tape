# Shared look and setup for every ff demo. Not runnable on its own -- each tape
# pulls it in with `Source docs/demo/common.tape` after its own `Output` line.
#
# Re-render everything with: ./scripts/record-demos.sh

Set Shell "bash"
# Matches the author's terminal; the CSS fallbacks keep this renderable
# anywhere.
Set FontFamily "JetBrainsMono Nerd Font Mono, JetBrains Mono, monospace"
Set FontSize 16
Set Theme "GruvboxDarkHard"  # matches the author's ghostty/helix; see: vhs themes
Set Width 1100
Set Height 500
Set Padding 14
Set Margin 24
Set MarginFill "#1d2021"
Set BorderRadius 10
Set WindowBar Colorful
# Default is 50fps, which roughly doubles the GIF for no visible gain.
Set Framerate 24
Set TypingSpeed 55ms
Set CursorBlink false

# Fixtures and prompt styling, off-camera. Explicit Sleep rather than Wait:
# Wait matches a default prompt pattern that the custom ❯ PS1 does not satisfy.
Hide
Type "source docs/demo/demo-env.sh" Enter
Sleep 600ms
Show
