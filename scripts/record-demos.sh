#!/usr/bin/env bash
# Re-render the demo GIFs in docs/demo/.
# Usage: ./scripts/record-demos.sh [tape ...]   (default: every docs/demo/ff-*.tape)
#
# Needs vhs, which is not in the default dev shell:
#   nix develop .#demo --command ./scripts/record-demos.sh
set -euo pipefail

# The tapes' Output paths are repo-relative, as is the demo-env.sh they source.
cd "$(dirname "$0")/.."

# Warn above this; GIFs are committed, so every re-record lands in history.
WARN_BYTES=$((1536 * 1024))

if ! command -v vhs >/dev/null 2>&1; then
  echo "error: vhs not found" >&2
  echo "run: nix develop .#demo --command $0" >&2
  exit 1
fi

tapes=("$@")
if [ ${#tapes[@]} -eq 0 ]; then
  # The glob deliberately skips common.tape, which is sourced, not run.
  tapes=(docs/demo/ff-*.tape)
fi

printf 'vhs:      %s\n' "$(command -v vhs)"
printf 'ff:       %s\n' "$(command -v ff || echo '<not on PATH>')"
printf 'version:  %s\n' "$(ff --version 2>/dev/null || echo 'unknown')"
printf 'tapes:    %s\n\n' "${#tapes[@]}"

for tape in "${tapes[@]}"; do
  printf '==> %s\n' "$tape"
  vhs "$tape"
done

printf '\nrendered:\n'
status=0
for gif in docs/demo/*.gif; do
  [ -f "$gif" ] || continue
  size=$(wc -c <"$gif" | tr -d ' ')
  printf '  %-28s %6s KiB\n' "$(basename "$gif")" "$((size / 1024))"
  if [ "$size" -gt "$WARN_BYTES" ]; then
    printf '  warning: %s is over %s KiB -- shorten it or drop Width\n' \
      "$gif" "$((WARN_BYTES / 1024))" >&2
    status=1
  fi
done
exit "$status"
