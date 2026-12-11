#!/usr/bin/env bash
# jj counterpart of scripts/hooks: wired by scripts/install-jj-aliases.sh as `jj gate` and `jj gpush`.
#
# Usage:
#   scripts/jj-gate.sh check            fast gates over trunk()..@
#   scripts/jj-gate.sh push [args...]   home-path + review ledger + tests, then `jj git push`
set -euo pipefail

die() { echo "❌ [jj-gate] $*" >&2; exit 1; }

command -v jj >/dev/null || die "jj is required"
jj() { command jj --color never "$@"; }
root=$(jj workspace root 2>/dev/null) || die "not inside a jj workspace"
cd "$root"

commit_id() {
  jj log -r "$1" --no-graph -T 'commit_id'
}

check_messages() {
  local revset=${1:-'trunk()..@'} trailer_only=${2:-0} ids id msg fail=0
  ids=$(jj log -r "$revset" --no-graph -T 'commit_id ++ "\n"') || die "cannot list $revset"
  msg=$(mktemp)
  for id in $ids; do
    jj log -r "commit_id($id)" --no-graph -T 'description' > "$msg"
    [ -s "$msg" ] || continue
    local args=("$msg")
    [ "$trailer_only" -eq 1 ] && args+=(--trailers-only)
    if ! scripts/hooks/commit-msg "${args[@]}"; then
      echo "   commit ${id:0:12}: fix with jj describe 'commit_id($id)'" >&2
      fail=1
    fi
  done
  rm -f "$msg"
  return "$fail"
}

check() {
  local f fail=0 rust=0 baseline checked
  local -a changed js=()
  mapfile -t changed < <(jj diff --from 'trunk()' --to @ --name-only)
  wait $!

  for f in "${changed[@]}"; do
    case "$f" in
      *.rs | Cargo.toml | */Cargo.toml | Cargo.lock | desktop-slint/ui/*) rust=1 ;;
      scripts/*.js) [ -f "$f" ] && js+=("$f") ;;
    esac
  done

  check_messages || return 1
  baseline=$(commit_id 'fork_point(trunk() | @)')
  checked=$(commit_id @)
  scripts/hooks/home-path.sh --between "$baseline" "$checked" || return 1

  if [ "$rust" -eq 1 ]; then
    echo "[jj-gate] cargo fmt --check (workspace)..."
    cargo fmt --all -- --check || { echo "❌ [jj-gate] cargo fmt failed. Run: cargo fmt --all" >&2; fail=1; }
    echo "[jj-gate] cargo clippy -D warnings (workspace, all targets)..."
    cargo clippy --workspace --all-targets -- -D warnings || { echo "❌ [jj-gate] clippy failed." >&2; fail=1; }
  fi

  for f in "${js[@]}"; do
    node --check --input-type=module < "$f" || { echo "❌ [jj-gate] node --check failed: $f" >&2; fail=1; }
  done
  return "$fail"
}

push() {
  local dry line u i remote="" in_plan=0 deletes=0 kind name what remote_sha to_id
  local -a updates=() update_remotes=()

  jj log -r @ --no-graph -T '' >/dev/null
  dry=$(jj --ignore-working-copy git push --dry-run "$@" 2>&1) || die "jj git push --dry-run failed: $dry"

  while IFS= read -r line; do
    if [[ "$line" =~ ^Changes\ to\ push\ to\ (.+):$ ]]; then
      remote=${BASH_REMATCH[1]}; in_plan=1; continue
    fi
    [[ "$line" =~ ^[[:space:]] && "$in_plan" -eq 1 ]] || { in_plan=0; continue; }
    [[ "$line" =~ ^[[:space:]]+(bookmark|tag):[[:space:]]+(.+)[[:space:]]\[(.*)\]$ ]] || die "unrecognized push plan line: $line"
    kind=${BASH_REMATCH[1]} name=${BASH_REMATCH[2]} what=${BASH_REMATCH[3]}
    case "$what" in
      "add to "*)               remote_sha=0; to_id=${what#add to } ;;
      "move "*" from "*" to "*) remote_sha=${what#*from }; remote_sha=${remote_sha%% to *}; to_id=${what##* to } ;;
      "delete "*)               deletes=$((deletes + 1)); continue ;;
      *) die "unrecognized push plan line: $line" ;;
    esac
    printf '%s\n' "refs/${kind}s/$name" | scripts/hooks/home-path.sh --ref || exit 1
    [ "$remote_sha" = 0 ] || remote_sha=$(commit_id "commit_id($remote_sha)")
    to_id=$(commit_id "commit_id($to_id)")
    updates+=("$remote_sha $to_id")
    update_remotes+=("$remote")
  done <<< "$dry"

  if [ "${#updates[@]}" -gt 0 ]; then
    for i in "${!updates[@]}"; do
      u=${updates[$i]}
      check_messages "trunk()..commit_id(${u#* })" 1 || exit 1
      scripts/hooks/home-path.sh --published "${u%% *}" "${u#* }" "${update_remotes[$i]}" || exit 1
    done
    if [ "${SKIP_REVIEW_GATE:-0}" = "1" ]; then
      echo "[review-gate] SKIP_REVIEW_GATE=1 — pushing unreviewed."
    else
      for u in "${updates[@]}"; do
        # shellcheck disable=SC2086
        scripts/review-gate.sh verify-push $u || exit 1
      done
    fi
    if [ "${SKIP_SLOW_GATES:-0}" = "1" ]; then
      echo "[jj-gate] SKIP_SLOW_GATES=1 — skipping test suites."
    else
      local cur parent empty_wc covered=0 tip
      cur=$(commit_id @)
      parent=$(jj log -r '@-' --no-graph -T 'commit_id')
      empty_wc=$(jj log -r 'empty() & @' --no-graph -T 'commit_id')
      for u in "${updates[@]}"; do
        tip=${u#* }
        if [ "$tip" = "$cur" ] || { [ "$tip" = "$parent" ] && [ -n "$empty_wc" ]; }; then covered=1; fi
      done
      if [ "$covered" -eq 1 ]; then
        echo "[jj-gate] cargo test --workspace..."
        cargo test --workspace || die "cargo test failed."
        echo "[jj-gate] node --test scripts/*.test.js..."
        node --test scripts/*.test.js || die "node --test failed."
      else
        echo "⚠  [jj-gate] pushed tip is not @ (or @- with empty @); local tests skipped." >&2
      fi
    fi
  elif [ "$deletes" -eq 0 ] && [[ "$dry" != *"Nothing changed."* ]]; then
    die "could not parse jj git push --dry-run output"
  fi

  # Another session may have moved a bookmark while the checks ran: push only what was checked.
  [ "$(jj --ignore-working-copy git push --dry-run "$@" 2>&1)" = "$dry" ] ||
    die "push plan changed during the checks; rerun jj gpush."
  jj --ignore-working-copy git push "$@"
}

case "${1:-}" in
  check) check ;;
  push)  shift; push "$@" ;;
  *)     die 'usage: jj-gate.sh {check | push [jj git push args]}' ;;
esac
