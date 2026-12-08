#!/usr/bin/env bash
# Enables tracked git hooks in scripts/hooks for this clone (shared across worktrees).
set -euo pipefail

current=$(git config --get core.hooksPath || true)
root=$(git rev-parse --show-toplevel)
if [ -n "$current" ] && [ "$current" != "scripts/hooks" ] && [ "$current" != "$root/scripts/hooks" ]; then
  echo "core.hooksPath is already '$current'; refusing to replace it." >&2
  exit 1
fi

git config core.hooksPath scripts/hooks
echo "Git hooks enabled (core.hooksPath = scripts/hooks). See scripts/CLAUDE.md."
