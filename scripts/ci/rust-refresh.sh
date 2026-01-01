#!/usr/bin/env bash
set -euo pipefail
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
# Fresh builds on reused targets: sources extracted with their commit times
# (git archive) can be older than artifacts built from another tree, and cargo
# decides by mtime, so a reused target could keep stale binaries. When the
# tree differs from the one this target last built, touch every file changed
# between the two (every tracked file when the old tree is unknown) and every
# uncommitted change, then stamp the tree. Regeneration refuses a binary older
# than the stamp (require_fresh).
tree_stamp="$CARGO_TARGET_DIR/.norn-built-tree"
refresh_sources() {
  mkdir -p "$CARGO_TARGET_DIR"
  local current previous
  current=$(git rev-parse 'HEAD^{tree}')
  previous=$(cat "$tree_stamp" 2> /dev/null || true)
  if [[ -n $previous ]] && git cat-file -e "$previous^{tree}" 2> /dev/null; then
    [[ $previous == "$current" ]] || git diff --name-only -z "$previous" "$current" | xargs -0 -r touch -c --
  else
    git ls-files -z | xargs -0 -r touch -c --
  fi
  { git diff --name-only -z HEAD; git ls-files -z --others --exclude-standard; } | xargs -0 -r touch -c --
  # The stamp changes only with the tree, so an up-to-date binary stays newer.
  [[ $previous == "$current" ]] || printf '%s\n' "$current" > "$tree_stamp"
}
refresh_sources
