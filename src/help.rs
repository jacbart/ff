/// Print usage information for the command line tool.
pub fn print_usage() {
    eprintln!("ff - fast fuzzy finder");
    eprintln!();
    eprintln!("Usage: ff [OPTIONS] [INPUT]");
    eprintln!("       <command> | ff [OPTIONS]");
    eprintln!();
    eprintln!("Arguments:");
    eprintln!("  [INPUT]  File, directory, URL, items to search through, or - for stdin");
    eprintln!();
    eprintln!("Options:");
    eprintln!("  -m, --multi-select             Enable multi-select mode");
    eprintln!("  -n, --line-number              Output line numbers (file input: 'file:line')");
    eprintln!("  -f, --filter <QUERY>           Print matches and exit, without the TUI");
    eprintln!(
        "      --height <N>               Max TUI height in lines (default: 50% of terminal)"
    );
    eprintln!("      --height-percentage <N>    Max TUI height as % of terminal");
    eprintln!("      --fullscreen               Start fullscreen (Ctrl+F toggles)");
    eprintln!(
        "  -p, --preview <cmd>            Preview command (repeatable, {{ext1,ext2}} to filter\n                                 by extension, 'auto' for smart detection,\n                                 'logs' for the built-in log renderer)"
    );
    eprintln!(
        "  -l, --logs                     Log mode: tint rows by severity and format the\n                                 selected record in the preview (= -p logs\n                                 --preview-auto)"
    );
    eprintln!(
        "      --follow, --no-follow      Stay on the newest item as input streams in (on by\n                                 default with --logs). Arrows pause it; End or\n                                 Ctrl+T re-attaches to the tail"
    );
    eprintln!(
        "      --preview-auto             Start with the preview pane visible (Ctrl+P toggles)"
    );
    eprintln!("      --prompt <text>            Prompt left of the query (default: \"> \")");
    eprintln!(
        "  -q, --query <text>             Start with this query already typed (Esc clears it)"
    );
    eprintln!(
        "  -b, --bottom                   Prompt on the last row, list above it (Up walks away\n                                 from the prompt)"
    );
    eprintln!(
        "      --highlight <shell>        Syntax-highlight items as shell code\n                                 (sh, bash, zsh, fish, nu)"
    );
    eprintln!("      --help-text                Show the keyboard help inside the TUI");
    eprintln!("  -h, --help                     Show this help message");
    eprintln!("  -V, --version                  Show version information");
    eprintln!();
    eprintln!("Flags may appear before, after, or between inputs. Use -- to end flag parsing,");
    eprintln!("for example: ff -- --name-starting-with-dashes");
    eprintln!();
    eprintln!("Examples:");
    eprintln!("  ff file.txt                    Select from file");
    eprintln!("  ff --height 10 file.txt        Flags can come first");
    eprintln!("  ff file.txt -m                 Multi-select from file");
    eprintln!("  ff ./src/                      Select from directory listing");
    eprintln!("  ff apple banana cherry         Select from inline items");
    eprintln!("  ls | ff                        Select from piped input");
    eprintln!("  git ls-files | ff -f src/      Print matches, no TUI (exit 1 if none)");
    eprintln!("  ff -f help ./src/              Filter a directory listing");
    eprintln!("  ls | ff -p 'cat'               Preview with cat (default rule)");
    eprintln!("  ls | ff -p 'bat {{rs,toml}}' -p 'glow {{md}}' -p 'cat'");
    eprintln!("  ls | ff -p 'bat' --preview-auto");
    eprintln!("  journalctl -fu nginx | ff --logs   Follow a unit's log, formatted in the preview");
    eprintln!(
        "  docker logs -f web 2>&1 | ff --logs   Tail a container (2>&1 captures its stderr)"
    );
    eprintln!("  history | ff -q 'git co'       Open with the query already typed");
    eprintln!("  history | ff -q 'git co' -b    Prefilled, fzf-style bottom prompt");
    eprintln!("  fc -rln 1 | ff --highlight zsh Shell history, syntax-highlighted");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_print_usage_does_not_panic() {
        print_usage();
    }
}
