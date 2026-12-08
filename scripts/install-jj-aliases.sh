#!/usr/bin/env bash
# Configures jj repo aliases (`jj gate`, `jj gpush`) and LF working-copy normalization.
set -euo pipefail

command -v jj >/dev/null || { echo "jj is required." >&2; exit 1; }

set_alias() {
  jj config set --repo "aliases.$1" \
    "[\"util\", \"exec\", \"--\", \"bash\", \"-c\", \"exec \\\"\$(jj workspace root)/scripts/jj-gate.sh\\\" $2 \\\"\$@\\\"\", \"jj-gate\"]"
}

set_alias gate check
set_alias gpush push
jj config set --repo working-copy.eol-conversion input
echo "jj aliases (gate, gpush) and working-copy.eol-conversion = input configured. See scripts/CLAUDE.md."
