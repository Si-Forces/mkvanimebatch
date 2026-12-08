#!/usr/bin/env bash
# Review-gate ledger for AGENTS.md's commit-review rule.
# Entries are keyed by `git patch-id`, so unchanged rebases/amends stay reviewed.
#
# Usage:
#   scripts/review-gate.sh record "<note>"
#   scripts/review-gate.sh record-range <base> <head> "<note>"
#   scripts/review-gate.sh status
#   scripts/review-gate.sh verify-push <remote-sha> <local-sha>
set -euo pipefail

die() { echo "[review-gate] $*" >&2; exit 1; }

MAIN=$(git rev-parse --verify --quiet "refs/remotes/origin/main^{commit}" || true)
LEDGER="${REVIEW_LEDGER:-$(git rev-parse --path-format=absolute --git-common-dir)/review-ledger.jsonl}"

require_commit() {
  git rev-parse --verify --quiet "$1^{commit}" ||
    die "$1 does not resolve to a commit (fetch first, or check the ref)"
}

patch_id_of() {
  local parent
  parent=$(git rev-parse --verify --quiet "$1^") || parent=$(git hash-object -t tree /dev/null)
  git diff-tree -p --binary "$parent" "$1" | git patch-id --verbatim | cut -d' ' -f1
}

review_base() {
  [ -n "$MAIN" ] || die "no origin/main; cannot determine review base (fetch first)"
  git merge-base "$MAIN" "$1" || die "$1 shares no history with origin/main"
}

note_json() {
  node -e 'process.stdout.write(JSON.stringify(process.argv[1]))' -- "$1"
}

record_commit() {
  local sha patch
  sha=$(require_commit "$1") || exit 1
  patch=$(patch_id_of "$sha") || die "cannot compute patch id of $sha"
  [ -n "$patch" ] || return 1
  mkdir -p "$(dirname "$LEDGER")"
  printf '{"commit":"%s","patch":"%s","at":"%s","note":%s}\n' \
    "$sha" "$patch" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$2" >> "$LEDGER"
}

is_reviewed() {
  local patch
  patch=$(patch_id_of "$1") || return 1
  [ -n "$patch" ] || return 0
  [ -f "$LEDGER" ] || return 1
  grep -Fq "\"patch\":\"$patch\"" "$LEDGER"
}

record() {
  [ $# -ge 2 ] || die 'usage: review-gate.sh record "<note>"'
  local note
  note=$(note_json "$2")
  if record_commit HEAD "$note"; then
    echo "[review-gate] recorded review for HEAD $(git rev-parse --short HEAD)"
  else
    echo "[review-gate] HEAD has an empty diff; nothing to record"
  fi
}

record_range() {
  [ $# -ge 4 ] || die 'usage: review-gate.sh record-range <base> <head> "<note>"'
  local base head note commits sha n=0
  base=$(require_commit "$2")
  head=$(require_commit "$3")
  note=$(note_json "$4")
  commits=$(git rev-list --reverse "$base..$head")
  for sha in $commits; do
    if record_commit "$sha" "$note"; then n=$((n + 1)); fi
  done
  echo "[review-gate] recorded review for $n commit(s) in $2..$3 (empty diffs need none)"
}

status() {
  local base commits sha mark unreviewed=0
  base=$(review_base HEAD)
  commits=$(git rev-list --reverse "$base..HEAD")
  printf 'commits since origin/main (%s):\n' "$(git rev-parse --short "$base")"
  for sha in $commits; do
    if is_reviewed "$sha"; then mark="reviewed"; else mark="NO REVIEW"; unreviewed=$((unreviewed + 1)); fi
    printf '  %-9s %-10s %s\n' "$(git rev-parse --short "$sha")" "$mark" "$(git log -1 --format=%s "$sha")"
  done
  if [ "$unreviewed" -ne 0 ]; then
    printf '\n[review-gate] %d commit(s) unreviewed. Run the Standards+Spec review, then:\n' "$unreviewed"
    echo "  scripts/review-gate.sh record-range $(git rev-parse --short "$base") HEAD \"<what you reviewed>\""
  fi
}

verify_push() {
  local base head commits sha n=0 exclude=() from fork
  head=$(require_commit "$2")
  if [[ "$1" =~ ^0+$ ]]; then base=$(review_base "$head"); else base=$(require_commit "$1"); fi
  from=$base
  if [ -n "$MAIN" ]; then
    exclude=("^$MAIN")
    if fork=$(git merge-base "$MAIN" "$head") && ! git merge-base --is-ancestor "$fork" "$base"; then
      from=$fork
    fi
  fi
  commits=$(git rev-list "$head" "^$base" "${exclude[@]}")
  for sha in $commits; do
    if ! is_reviewed "$sha"; then
      {
        echo ""
        echo "❌ [review-gate] refusing to push: $(git rev-parse --short "$sha") has no recorded review."
        echo "   $(git log -1 --format=%s "$sha")"
        echo "   Record after Standards+Spec review:"
        echo "     scripts/review-gate.sh record-range $(git rev-parse --short "$from") $(git rev-parse --short "$head") \"<what you reviewed>\""
        echo "   Bypass: SKIP_REVIEW_GATE=1 git push"
        echo ""
      } >&2
      exit 1
    fi
    n=$((n + 1))
  done
  echo "[review-gate] all $n pushed commit(s) reviewed"
}

case "${1:-status}" in
  record)       record "$@" ;;
  record-range) record_range "$@" ;;
  status)       status ;;
  verify-push)  [ $# -ge 3 ] || die 'usage: review-gate.sh verify-push <remote-sha> <local-sha>'
                verify_push "$2" "$3" ;;
  *)            die 'usage: review-gate.sh {record "<note>" | record-range <base> <head> "<note>" | status | verify-push <remote-sha> <local-sha>}' ;;
esac
