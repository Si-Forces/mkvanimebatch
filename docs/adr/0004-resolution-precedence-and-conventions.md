# 0004. Resolution Precedence and Naming Conventions

> **Status**: Accepted (consolidated current state; see also ADR-0008)
> **Date**: 2026-03-15
> **Context**: Media Engine Context

## Context

Asset resolution, episode numbering, and track/cover/chapter/font conventions encode deliberate fansub heuristics. Recording the settled rules prevents regressions and re-litigation.

## Decision

1. **Subtitle source precedence**: manual Track Assignment → adjacent external → embedded → nearest ancestor external → explicit `--assets-dir` fallback.
   - Source tier beats language: an adjacent English `.ass` beats an embedded Indonesian track, while an embedded track beats a parent-directory external subtitle.
   - A missing explicit Track Assignment fails fast at preflight and resolution; it never falls back to automatic matching (ADR-0008).
   - **Unnumbered Videos** (videos whose filename carries no parseable `Episode Info`, such as `Movie.mkv`, `Bonus.mkv`, or `NCOP.mkv`) bypass all automatic subtitle tiers—including embedded tracks and `--assets-dir`—and are skipped by Remux unless targeted by an explicit manual Track Assignment. This prevents mixed TV release folders from remuxing unnumbered extras automatically; Desktop Core's Queue metadata and Episode Inspector ladder mirror this rule.
   - Within one directory, an **exact** season match (both seasons known and equal) ranks above an **open** match (either season unknown), then ASS over other formats, then language (`ind` > `und` > `eng` > other), dialogue keywords, shorter filename, and scan order.

2. **Episode numbering & fractional suffixes**:
   - `domain::format_ep` zero-pads the integer part and keeps numeric fractional suffixes (1–2 digits, e.g., `01.5`, `02.25`) verbatim.
   - `parse_episode` rejects audio-channel layout numbers (`1.0`, or `2`/`4`/`5`/`6`/`7` with `.0`/`.1`) in bracketed, bare, compact-dash, or qualifier positions unless zero-padded (`04.1`) or preceded by a spaced dash (`Show - 5.1`), and strips technical tails (`10-bit`, `1080p`).

3. **Commentary detection**:
   - `domain::COMMENTARY_RE` (audio selection only) is case-insensitive and word-bounded, including `\bad\b` for audio-description tracks. Commentary tracks are chosen only when every audio track looks like commentary.

4. **Cover precedence**:
   - Episode covers: `<video-stem>_cover.<ext>`, `<video-stem>.cover.<ext>`, or an adjacent `<video-stem>.<ext>`.
   - Directory covers: `cover.<ext>` or `folder.<ext>` only. An inapplicable `*_cover` image is never treated as a directory cover.
   - Resolution order: nearest directory, then exact season before open, then `_cover` > `.cover` > adjacent bare stem > `cover` > `folder`, then natural filename order. Release covers override embedded artwork; `--assets-dir` covers apply only when the video has no embedded cover.

5. **Chapter precedence & leftover claims**:
   - Numbered chapter `.xml` files (containing `<Chapters>`) resolve by nearest directory, exact season before open, then index order. Release chapters replace embedded chapters; `--assets-dir` chapters apply only when the video has none.
   - An unnumbered chapter `.xml` is claimed only from the video's own directory, when it is that directory's sole unnumbered chapter file and exactly one discovered video in the whole directory (selected or unselected) lacks both a matching chapter file and embedded chapters.

6. **Font directory precedence**:
   - First non-empty candidate wins: explicit `--fonts-dir` → nearest ancestor `fonts`/`font`/`attachments` folder containing fonts → `--assets-dir` fallback → `<video-dir>/fonts`. If empty, remux keeps the video's embedded fonts.
