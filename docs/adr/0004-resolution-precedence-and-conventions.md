# 0004. Resolution Precedence and Naming Conventions

> **Status**: Accepted (consolidated current state; see also ADR-0008)
> **Date**: 2026-03-15
> **Context**: Media Engine Context

## Context

Asset resolution, episode numbering, and track/cover/chapter/font conventions encode deliberate fansub heuristics. Recording the settled rules prevents regressions and re-litigation.

## Decision

1. **Subtitle source precedence**: manual Track Assignment → adjacent external → embedded → nearest ancestor external → explicit `--assets-dir` fallback.
   - With Automatic, source tier beats language. An adjacent English `.ass` beats an embedded Indonesian track, which beats an ancestor file.
   - With an explicit desktop preference, matching language wins across eligible automatic tiers before distance, season exactness or format. Keep episode and season eligibility, manual precedence, and the same ranking for ties and fallback. Extract applies the language preference only within embedded ASS and SSA.
   - A missing explicit Track Assignment fails fast at preflight and resolution; it never falls back to automatic matching (ADR-0008).
   - **Unnumbered Videos** (videos whose filename carries no parseable `Episode Info`, such as `Movie.mkv`, `Bonus.mkv`, or `NCOP.mkv`) bypass all automatic subtitle tiers—including embedded tracks and `--assets-dir`—and are skipped by Remux unless targeted by an explicit manual Track Assignment. This prevents mixed TV release folders from remuxing unnumbered extras automatically; Desktop Core's Queue metadata and Episode Inspector ladder mirror this rule.
   - For Automatic and ties within one directory, an **exact** season match (both seasons known and equal) ranks above an **open** match (either season unknown), then ASS over other formats, then language (`ind` > `und` > `eng` > other), Dialogue Cues, shorter filename, and scan order. Equivalent codes (`id`, `ind`, `id-ID`) rank the same.
   - Embedded subtitles rank by format, language and Dialogue Cues, then the lower track ID.
   - **Dialogue Cues** sort subtitle files and embedded subtitles into three levels: dialogue, then unmarked, then signs-only. Any punctuation separates words. `full`, `dialogue`, `dialog`, `main` and `complete` always mean dialogue. Otherwise a Signs Marker (`signs`, `songs`, `karaoke`, `forced`) means signs-only. Otherwise `indo`, `indonesia` and `indonesian` mean dialogue: a spelled-out language outside brackets ranks as `und`, and without this cue the shorter `Show 01 English.ass` would beat `Show 01 Indonesian.ass`. `sign` and `song` are not markers because they appear in show titles.

2. **Episode numbering & fractional suffixes**:
   - Strip all recognized subtitle language markers before episode parsing so a numeric region such as `es-419` cannot become an episode. The rightmost marker supplies the language. Recognize explicit track markers after spaces as well as separators.
   - Bracketed codes match the full ISO catalog, except that a leading code outside the common bare-suffix list names a release group (`[SSA]`, `[sam]`), not a language. Uppercase `[CR]` marks a release source in any position.
   - Accept a leading unbracketed tag when it is hyphenated and followed by a dot or underscore (`es-419.Show 01`), or when a track marker or subtitle descriptor follows. Other bare codes there are title words (`No.Game.No.Life`). Allow a space before a trailing hyphenated tag. Validate inferred BCP-47 subtags against the IANA registry and strip trailing subtitle descriptors while preserving valid regions.
   - `domain::format_ep` zero-pads the integer part and keeps numeric fractional suffixes (1–2 digits, e.g., `01.5`, `02.25`) verbatim.
   - `parse_episode` rejects audio-channel layout numbers (`1.0`, or `2`/`4`/`5`/`6`/`7` with `.0`/`.1`) in bracketed, bare, compact-dash, or qualifier positions unless zero-padded (`04.1`) or preceded by a spaced dash (`Show - 5.1`), and strips technical tails (`10-bit`, `1080p`).

3. **Tracks and language tags**:
   - Remux keeps the first video stream and its flags. Keep original leaves its language alone (so a video track omitting both language elements previews and remuxes with Matroska's `eng` default). An explicit video language overrides only that output track's tag.
   - Exclude audio identified by `FlagCommentary`, `FlagVisualImpaired` or the commentary/audio description name heuristic whenever regular audio exists. Prefer the requested audio language within the eligible pool, falling back to Automatic. For matches, prefer stereo dialogue, then stereo, then original order. Only the five explicit dialogue words count as Dialogue Cues for audio, split on punctuation in the same way.
   - Match ISO 639 aliases and BCP-47 primary subtags. Normalize compound tags inferred from filenames (for example, `eng-gb` becomes `en-GB`). Preserve the effective audio and subtitle tags including region or script, even during FLAC conversion. Explicitly write `und` for audio and subtitles identified as untagged or undetermined.
   - A nonempty `LanguageIETF` overrides `Language` in both probes. For audio and subtitle tracks, native EBML treats missing elements as unknown. Under RFC 9559 §5.1.4.1.19 the `mkvmerge -J` fallback reports omitted language as `eng`, indistinguishable from explicit English in JSON.

4. **Cover precedence**:
   - Episode covers: `<video-stem>_cover.<ext>`, `<video-stem>.cover.<ext>`, or an adjacent `<video-stem>.<ext>`.
   - Directory covers: `cover.<ext>` or `folder.<ext>` only. An inapplicable `*_cover` image is never treated as a directory cover.
   - Resolution order: nearest directory, then exact season before open, then `_cover` > `.cover` > adjacent bare stem > `cover` > `folder`, then natural filename order. Release covers override embedded artwork; `--assets-dir` covers apply only when the video has no embedded cover.

5. **Chapter precedence & leftover claims**:
   - Numbered chapter `.xml` files (containing `<Chapters>`) resolve by nearest directory, exact season before open, then index order. Release chapters replace embedded chapters; `--assets-dir` chapters apply only when the video has none.
   - An unnumbered chapter `.xml` is claimed only from the video's own directory, when it is that directory's sole unnumbered chapter file and exactly one discovered video in the whole directory (selected or unselected) lacks both a matching chapter file and embedded chapters.

6. **Font directory precedence**:
   - First non-empty candidate wins: explicit `--fonts-dir` → nearest ancestor `fonts`/`font`/`attachments` folder containing fonts → `--assets-dir` fallback → `<video-dir>/fonts`. If empty, remux keeps the video's embedded fonts.
