#!/usr/bin/env bash
# Blocks accidental commits/pushes containing the local $HOME or $USERPROFILE path.
# Reports file:line (or commit file:line) without printing the matched line text.
#
# Usage:
#   home-path.sh --staged
#   home-path.sh --between <base> <tip>
#   home-path.sh --published <old> <new> [remote]
#   home-path.sh --text <label>          (reads stdin)
#   home-path.sh --ref                   (reads stdin)
set -euo pipefail

# Build lowercase search needles from HOME / USERPROFILE (ignoring 1-segment homes like /root).
needles=()
add_needle() {
  local raw="${1%/}"
  raw="${raw%\\}"
  local stripped="${raw#/}"
  [[ "$stripped" == */* || "$stripped" == *\\* ]] || return 0
  needles+=("$raw")
  # Claude Code dashed form: /home/alice -> -home-alice
  local dashed
  dashed=$(printf '%s' "$raw" | LC_ALL=C tr -c 'A-Za-z0-9' '-')
  [ -n "$dashed" ] && needles+=("$dashed")
}

if [ -n "${HOME:-}" ]; then
  add_needle "$HOME"
  if [ -d "$HOME" ]; then
    resolved=$(cd "$HOME" && pwd -P 2>/dev/null || true)
    [ -n "$resolved" ] && [ "$resolved" != "${HOME%/}" ] && add_needle "$resolved"
  fi
fi
if [ -n "${USERPROFILE:-}" ]; then
  add_needle "$USERPROFILE"
  add_needle "${USERPROFILE//\\//}"
  # The doubled backslashes of a JSON or TOML string.
  add_needle "${USERPROFILE//\\/\\\\}"
fi

[ "${#needles[@]}" -gt 0 ] || exit 0
HP_NEEDLES=$(printf '%s\n' "${needles[@]}" | awk '!seen[tolower($0)]++ { print tolower($0) }')
export HP_NEEDLES

scan_stream() {
  local kind="$1" label="${2:-}"
  local hits
  hits=$(LC_ALL=C awk -v kind="$kind" -v label="$label" '
    BEGIN {
      n = split(ENVIRON["HP_NEEDLES"], raw, "\n")
      for (i = 1; i <= n; i++) if (raw[i] != "") needles[++m] = raw[i]
    }
    function has_hit(s,   low, i) {
      low = tolower(s)
      for (i = 1; i <= m; i++) if (index(low, needles[i]) > 0) return 1
      return 0
    }
    kind == "text" {
      if (has_hit($0)) print label ":" NR
      next
    }
    kind == "messages" {
      if (/^commit [0-9a-f]{40,}$/) { sha = substr($2, 1, 12); line = 0; next }
      line++
      if (has_hit($0)) print sha " message:" line
      next
    }
    # Unified diff (staged, between, or git log -p)
    /^commit [0-9a-f]{40,}$/ { sha = substr($2, 1, 12); file = ""; next }
    # Any other `+++` spelling still reports, with the name as git printed it.
    /^\+\+\+ / { file = substr($0, 5); sub(/^b\//, "", file); next }
    /^@@ / {
      if (match($0, /\+[0-9]+/)) line = substr($0, RSTART + 1, RLENGTH - 1) + 0
      next
    }
    /^\+/ && !/^\+\+\+/ {
      if (file != "" && has_hit(substr($0, 2))) {
        print (sha != "" ? sha " " : "") file ":" line
      }
      line++
    }
  ')
  if [ -n "$hits" ]; then
    {
      echo ""
      echo "❌ [home-path] refusing to commit/push paths that name your home directory:"
      printf '%s\n' "$hits" | sed 's/^/     /'
      echo ""
      echo "   Replace local home paths with relative paths, ~, or placeholders."
      echo ""
    } >&2
    return 1
  fi
}

# Pin the diff format against user config (diff.noprefix, diff.mnemonicPrefix, quoted names).
diff_git=(git -c core.quotePath=false)
diff_opts=(--src-prefix=a/ --dst-prefix=b/ --no-ext-diff --no-textconv -U0 --no-color --text)

case "${1:-}" in
  --staged)
    "${diff_git[@]}" diff --cached "${diff_opts[@]}" | scan_stream diff
    ;;
  --between)
    [ $# -eq 3 ] || { echo "usage: home-path.sh --between <base> <tip>" >&2; exit 2; }
    "${diff_git[@]}" diff "${diff_opts[@]}" "$2" "$3" | scan_stream diff
    ;;
  --published)
    [ $# -ge 3 ] || { echo "usage: home-path.sh --published <old> <new> [remote]" >&2; exit 2; }
    old="$2" new="$3" remote="${4:-origin}"
    range=("$new")
    if [[ "$old" =~ ^0+$ ]]; then
      if git rev-parse --verify --quiet "refs/remotes/$remote/main^{commit}" >/dev/null; then
        range+=("^refs/remotes/$remote/main")
      fi
    else
      range+=("^$old")
    fi
    git log --format='commit %H%n%B' "${range[@]}" | scan_stream messages
    "${diff_git[@]}" log -p "${diff_opts[@]}" --format='commit %H' "${range[@]}" | scan_stream diff
    ;;
  --text)
    [ $# -eq 2 ] || { echo "usage: home-path.sh --text <label>" >&2; exit 2; }
    scan_stream text "$2"
    ;;
  --ref)
    scan_stream text "ref"
    ;;
  *)
    echo "usage: home-path.sh {--staged | --between <base> <tip> | --published <old> <new> [remote] | --text <label> | --ref}" >&2
    exit 2
    ;;
esac
