#!/usr/bin/env bash
# Sourced by every tape's hidden preamble (see common.tape).
#
# Two jobs: build a throwaway sandbox so recordings don't drift as this repo
# changes, and style the prompt. Recording inside the repo would put target/,
# result and .direnv in frame and re-shuffle items on every commit.

# \[ \] mark the non-printing bytes so bash measures the line correctly.
# Blue directory, green prompt character -- the author's starship config without
# the dependency (and without its git/runtime segments, which would be noise).
export PS1='\[\e[34m\]\W\[\e[0m\] \[\e[32m\]❯\[\e[0m\] '
export PS2='  '
export LANG=C.UTF-8
export CLICOLOR=1
# Keep the demo keystrokes out of the real history file.
export HISTFILE=/dev/null

# The host's ~/.config/bat and ~/.cache/bat belong to a different bat build;
# without this the first preview renders a cache-mismatch error. Kept outside
# FF_DEMO_DIR because ff-nav lists hidden entries.
export BAT_CONFIG_DIR="/tmp/ff-demo-bat"
export BAT_CONFIG_PATH="$BAT_CONFIG_DIR/config"
export BAT_CACHE_PATH="$BAT_CONFIG_DIR/cache"
export BAT_THEME="gruvbox-dark"
mkdir -p "$BAT_CONFIG_DIR/cache" "$BAT_CONFIG_DIR/themes" "$BAT_CONFIG_DIR/syntaxes"
: > "$BAT_CONFIG_PATH"

# A fixed /tmp path, not $TMPDIR: inside `nix develop` that is a long
# nix-shell.XXXX directory, and it shows up in ff-nav's ".." and "." previews.
# Nested one level down so the ".." preview lands on a tidy parent
# instead of whatever else is sitting in /tmp.
export FF_DEMO_ROOT="${FF_DEMO_ROOT:-/tmp/ff-sandbox}"
export FF_DEMO_DIR="$FF_DEMO_ROOT/ff-demo"
rm -rf "$FF_DEMO_ROOT"
mkdir -p "$FF_DEMO_DIR"/src "$FF_DEMO_DIR"/docs "$FF_DEMO_DIR"/assets

# Ten entries: enough that filtering has work to do, few enough that the box
# visibly shrinks to fit them instead of hitting the 50% ceiling.
cat > "$FF_DEMO_DIR/src/main.rs" <<'RS'
use ff::FuzzyFinderSession;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (session, tui) = FuzzyFinderSession::new(false);
    let runner = tokio::spawn(tui);

    for item in ["apple", "banana", "cherry", "date"] {
        session.add(item).await?;
    }

    println!("selected: {:?}", runner.await??);
    Ok(())
}
RS

cat > "$FF_DEMO_DIR/src/fuzzy.rs" <<'RS'
/// Score a candidate against a query.
///
/// Consecutive matches and word-boundary hits outrank scattered ones, so
/// "fzf" ranks `fuzzy_finder.rs` above `file_zip_format.rs`.
pub fn score(query: &str, candidate: &str) -> Option<i64> {
    let mut chars = candidate.char_indices();
    let mut total = 0;
    for needle in query.chars() {
        let (idx, _) = chars.find(|(_, c)| c.eq_ignore_ascii_case(&needle))?;
        total += 16 - i64::try_from(idx).unwrap_or(16).min(16);
    }
    Some(total)
}
RS

cat > "$FF_DEMO_DIR/src/tui.rs" <<'RS'
//! Terminal rendering.
//!
//! Hard rule: results go to stdout, the UI goes to stderr. `ff | next` has to
//! stay clean, so nothing in this module may touch stdout.

use std::io::{self, Write};

pub fn draw(rows: &[String]) -> io::Result<()> {
    let mut out = io::stderr().lock();
    for row in rows {
        writeln!(out, "  {row}")?;
    }
    out.flush()
}
RS

cat > "$FF_DEMO_DIR/src/preview.rs" <<'RS'
//! Preview rules: `bat {rs,toml}` applies to those extensions, a rule with no
//! braces is the default, and `auto` picks a sensible command per item.

pub struct PreviewRule {
    pub cmd: String,
    pub exts: Vec<String>,
}
RS

cat > "$FF_DEMO_DIR/Cargo.toml" <<'TOML'
[package]
name = "demo"
version = "0.1.0"
edition = "2024"

[dependencies]
ff = "2.0"
tokio = { version = "1", features = ["rt", "macros"] }
TOML

cat > "$FF_DEMO_DIR/README.md" <<'MD'
# demo

A sandbox tree, built fresh by `docs/demo/demo-env.sh` every time a tape runs.
MD

cat > "$FF_DEMO_DIR/docs/architecture.md" <<'MD'
# Architecture

Dependency direction is one-way: `cli -> tui -> fuzzy`. The matcher must
compile with no default features, which is what keeps crossterm and tokio out
of it.
MD

cat > "$FF_DEMO_DIR/notes.txt" <<'TXT'
- height is a ceiling, not a fixed size
- Ctrl+P toggles the preview pane
- --filter skips the TUI entirely
TXT

cat > "$FF_DEMO_DIR/build.sh" <<'TXT'
#!/usr/bin/env bash
echo "building the demo..."
TXT
chmod +x "$FF_DEMO_DIR/build.sh"

# Not a real PNG, but a real binary: NUL bytes and invalid UTF-8, so ff-nav's
# content sniff classifies it as binary and hands it to the system opener.
printf '\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\xff\xfe\x00\x10' \
  > "$FF_DEMO_DIR/assets/logo.png"

cd "$FF_DEMO_DIR" || return 1
clear
