#!/usr/bin/env bash
# Builds the GitHub release page for a tag from docs/release-notes.md.
# Used by .github/workflows/release.yml (the release-notes check and the publish job).
#
# Usage:
#   scripts/release-body.sh check <tag> <commit>
#       Refuse to release <tag> from <commit> unless the tag is v<version> with
#       notes for <version>, <version> is the workspace version (or, on a plain
#       MAJOR.MINOR.PATCH workspace version, its release candidate rc.N:
#       v2.0.0-rc.1 on 2.0.0) with no "-" inside its pre-release, and the tag,
#       if origin already has it, peels to <commit>.
#       Print "prerelease=true" when the version has a "-" before any "+" build
#       metadata, else "prerelease=false".
#   scripts/release-body.sh notes <version> [notes-file]
#       Print the notes of the "## <version>" section: the intro and the
#       "### Downloads" subsection are dropped, other "###" headings become "##".
#   scripts/release-body.sh page <version> <bundle-dir> [notes-file]
#       Print the full release page for <version>.
#
# <version> has no leading "v" and is matched literally against the heading.
# A pre-release version ("-" before any "+") falls back to the base
# "## <version-before-hyphen>" heading if no exact pre-release section exists.

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# Extract the promoted notes of one literal "## <heading>" section.
# Exits 3 if the heading is absent.
extract_section() {
  local heading="$1" file="$2"
  # ENVIRON (not -v) keeps the version literal: -v would process backslash escapes.
  V="$heading" awk '
    /^## / { insec = ($2 "" == ENVIRON["V"]); found = found || insec; keep = 0; next }
    insec && /^### / {
      h = $0; sub(/[[:space:]]+$/, "", h)
      keep = (h != "### Downloads")
      if (keep) sub(/^#/, "")
    }
    insec && keep
    END { if (!found) exit 3 }
  ' "$file"
}

# Print the promoted notes of one section. For a pre-release version ("-" before
# any "+"), fall back to the base "## <version-before-hyphen>" section if no exact
# section exists. Exit 1 with an ::error:: if missing or empty.
notes() {
  local version="$1" file="$2" heading="$1" rc=0 out="" base=""
  out="$(extract_section "$heading" "$file")" || rc=$?
  if [ "$rc" -eq 3 ] && [[ "${version%%+*}" == *-* ]] && [ -n "${version%%-*}" ]; then
    base="${version%%-*}"
    heading="$base"
    rc=0
    out="$(extract_section "$heading" "$file")" || rc=$?
  fi
  if [ "$rc" -eq 3 ]; then
    if [ -n "$base" ]; then
      echo "::error::${file#"$root"/} has no '## $version' or '## $base' section" >&2
    else
      echo "::error::${file#"$root"/} has no '## $version' section" >&2
    fi
    return 1
  elif [ "$rc" -ne 0 ]; then
    return "$rc"
  fi
  if [ -z "$out" ]; then
    echo "::error::'## $heading' in ${file#"$root"/} has no notes: add a '###' section other than Downloads" >&2
    return 1
  fi
  printf '%s\n' "$out"
}

page() {
  local version="$1" dir="$2" file="$3" notes_text f deb rpm appimage

  deb="mkv-anime-batch_${version}_amd64.deb"
  rpm="mkv-anime-batch-${version}-1.x86_64.rpm"
  appimage="mkv-anime-batch-${version}-x86_64.AppImage"

  # The table below names these files; fail if the bundles came out under other names.
  for f in "$deb" "$rpm" "$appimage"; do
    if [ ! -e "$dir/$f" ]; then
      echo "::error::expected bundle $dir/$f is missing" >&2
      return 1
    fi
  done

  notes_text="$(notes "$version" "$file")"

  cat <<'EOF'
MKV Anime Batch is a desktop app and a command-line tool (`mkv-cli`) that remux or extract a whole folder of anime fansub MKV episodes in one run. See the [README](https://github.com/Si-Forces/mkvanimebatch#readme) for install and usage.

## Downloads

### Windows (x64)

| File | Description |
|------|-------------|
| `mkv-anime-batch.exe` | Desktop app, single executable |
| `MKV_Anime_Batch_Portable_win64.zip` | Desktop app, portable zip |
| `mkv-cli-x86_64-pc-windows-msvc.zip` | Command-line tool |

### Linux (x86_64)

| File | Description |
|------|-------------|
EOF
  printf '| `%s` | Desktop app, portable AppImage (`glibc` 2.39+) |\n' "$appimage"
  printf '| `%s` | Desktop app for Debian 13+ and Ubuntu 24.04+ |\n' "$deb"
  printf '| `%s` | Desktop app for Fedora 40+ |\n' "$rpm"
  cat <<'EOF'
| `mkv-cli-x86_64-unknown-linux-gnu.tar.gz` | Command-line tool |

Each CLI archive has a `.sha256` file. There is no macOS build.

## Requirements

- `mkvmerge` and `mkvextract` ([MKVToolNix](https://mkvtoolnix.download/)), and `ffmpeg` with `libopus` ([FFmpeg](https://ffmpeg.org/)), all on your `PATH`.
- The Windows MKVToolNix installer does not add itself to `PATH`. Add `C:\Program Files\MKVToolNix` yourself.
- On Windows, the desktop app and `mkv-cli` need the [Microsoft Visual C++ Redistributable](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist) (x64). Install it if Windows reports that `MSVCP140.dll` or `VCRUNTIME140.dll` was not found.
- On Linux, the `.deb` and `.rpm` declare their required system libraries. The AppImage bundles no shared libraries: run `chmod +x` on it first, and it requires `glibc` and `libstdc++` at least as new as Ubuntu 24.04's (`glibc` 2.39+), with OpenGL/EGL, Wayland or X11, `xkbcommon`, `fontconfig`, `freetype`, and `harfbuzz` installed.

## Quick start (CLI)

With `mkv-cli` on your `PATH` (or run it by its full path):

```bash
# Print the inspection manifest (JSON), writing no media
mkv-cli --input-dir "/path/to/series" --plan

# Show what a remux would do, without writing anything
mkv-cli --input-dir "/path/to/series" --dry-run

# Remux every episode into an Output/ folder beside each MKV
mkv-cli --input-dir "/path/to/series"
```

The full option list is in the [README](https://github.com/Si-Forces/mkvanimebatch#command-line-mkv-cli).

EOF
  printf '%s\n\n' "$notes_text"
  cat <<'EOF'
## Built with Slint

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/v1.19.0/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)

The desktop UI is built with [Slint](https://slint.dev), used under the [Slint Royalty-free 2.0 license](https://github.com/slint-ui/slint/blob/v1.19.0/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md).
EOF
}

check() {
  local tag="$1" commit="$2" version cargo_version remote
  # The tag can come from a dispatch input and reaches the ::error:: lines below, so
  # refuse anything that is not a plain version tag (a newline could inject workflow commands).
  if [[ ! "$tag" =~ ^v[0-9A-Za-z.+-]+$ ]]; then
    echo "::error::the release tag is not of the form v<version>" >&2
    return 1
  fi
  version="${tag#v}"
  # GitHub renames a '+' in an uploaded asset's name, which would break the page's download table.
  if [[ "$version" == *+* ]]; then
    echo "::error::tag $tag has build metadata ('+'), which GitHub renames in uploaded asset names" >&2
    return 1
  fi
  notes "$version" "$root/docs/release-notes.md" > /dev/null
  cargo_version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml")"
  cargo_version="${cargo_version%%$'\n'*}"
  if [ -z "$cargo_version" ]; then
    echo "::error::could not read the workspace version from Cargo.toml" >&2
    return 1
  fi
  # A release candidate tag also passes on its release's version (v2.0.0-rc.1 on 2.0.0), so the
  # release can be tagged on the commit its last rc passed on (ADR-0017). Only a plain
  # MAJOR.MINOR.PATCH workspace version has such tags, spelt rc.N (N without a leading zero)
  # and no other way: they package as 2.0.0~rc.N, and rpm reads rc1 as rc.1.
  local rc_re="^${cargo_version//./\\.}-rc\\.(0|[1-9][0-9]*)\$"
  if [ "$version" != "$cargo_version" ] &&
    ! { [[ "$cargo_version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] && [[ "$version" =~ $rc_re ]]; }; then
    echo "::error::tag $tag does not match the workspace version $cargo_version" >&2
    return 1
  fi
  # deb and rpm versions write a pre-release's first '-' as '~' (release.yml), and an RPM version
  # holds no other '-', so a workspace pre-release version with one (2.1.0-beta-1) cannot package.
  if [[ "$version" == *-*-* ]]; then
    echo "::error::tag $tag has a '-' inside its pre-release, which an RPM version cannot hold; use dots (v2.0.0-rc.1)" >&2
    return 1
  fi

  # An annotated tag lists its tag object as refs/tags/X and its commit as refs/tags/X^{}.
  remote="$(git -C "$root" ls-remote origin "refs/tags/$tag" "refs/tags/$tag^{}" |
    T="refs/tags/$tag" awk '$2 == ENVIRON["T"] { tag = $1 } $2 == ENVIRON["T"] "^{}" { peeled = $1 }
      END { print (peeled != "" ? peeled : tag) }')" || {
    echo "::error::could not list tag $tag on origin" >&2
    return 1
  }
  if [ -n "$remote" ] && [ "$remote" != "$commit" ]; then
    echo "::error::tag $tag points at $remote, not at the built commit $commit; to republish it, dispatch the workflow from the tag" >&2
    return 1
  fi

  if [[ "$version" == *-* ]]; then
    echo "prerelease=true"
  else
    echo "prerelease=false"
  fi
}

case "${1:-}" in
  check)
    [ $# -eq 3 ] || { echo "usage: $0 check <tag> <commit>" >&2; exit 2; }
    check "$2" "$3"
    ;;
  notes)
    [ $# -ge 2 ] && [ $# -le 3 ] || { echo "usage: $0 notes <version> [notes-file]" >&2; exit 2; }
    notes "$2" "${3:-$root/docs/release-notes.md}"
    ;;
  page)
    [ $# -ge 3 ] && [ $# -le 4 ] || { echo "usage: $0 page <version> <bundle-dir> [notes-file]" >&2; exit 2; }
    page "$2" "$3" "${4:-$root/docs/release-notes.md}"
    ;;
  *)
    echo "usage: $0 check <tag> <commit> | notes <version> [notes-file] | page <version> <bundle-dir> [notes-file]" >&2
    exit 2
    ;;
esac
