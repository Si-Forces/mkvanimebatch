# Media Engine Context

Parses, indexes, scores, probes, and executes anime fansub batch remuxing and extraction. Owns every decision about what ends up in an output file.

## Domain Glossary

| Term | Definition |
| :--- | :--- |
| **Input Directory** | The folder the user chooses as the starting point for inspection or a batch run. It can be a single Release Directory or contain several releases in subfolders. |
| **Release Directory** | A directory containing video files, subtitles, chapter XMLs, cover images, and fonts for one anime release. |
| **Asset Resolver** | Discovers, indexes, and matches external/embedded subtitles, chapters, and covers across a release and its ancestors. |
| **Release Preparer** | Per-batch preparer (`assets.rs`) that resolves each Release Directory's fonts directory and caches directory scans and asset indices across shared ancestors. |
| **Episode Info** | Parsed episode identity: optional season, `EpisodeType` (`Episode`, `Part`, `Ova`, `Special`), and episode number (with 1–2 digit fractional suffixes preserved). |
| **Unnumbered Video** | A discovered video whose filename carries no Episode Info (such as a movie, bonus, or creditless opening). _Avoid_: unparsed episode, unparseable video. |
| **Item ID** | Canonical relative POSIX path of a discovered video inside `--input-dir` (backslashes → `/`, `.` dropped, repeated separators collapsed, significant whitespace preserved). |
| **Subtitle Source** | A manual Track Assignment wins. Automatic checks adjacent external, embedded, nearest ancestor external and `--assets-dir` in order. An explicit subtitle preference prioritizes matching languages across those four sources. |
| **Language Preferences** | Independent choices for the Remux video tag and audio language, and the subtitle language in both modes. Each can retain the engine default. |
| **Selected Subtitle Track** | The single subtitle chosen for an episode. Remux can use a file or an embedded track. Extract considers embedded ASS and SSA only. |
| **Language Fallback** | The engine uses Automatic ranking when no eligible audio or subtitle matches an explicit preference. The chosen track retains its own language. |
| **Dialogue Cue** | A word in a track name or subtitle filename suggesting that it carries the full dialogue. An Indonesian word is a cue only for subtitles, and only without a Signs Marker. |
| **Signs Marker** | A word in a subtitle's name suggesting that it covers only on-screen text, songs or forced lines. Such a subtitle ranks below an unmarked one, unless its name also has an explicit cue such as "full" or "dialogue". |
| **Episode / Directory Cover** | Episode covers (`<stem>_cover`, `<stem>.cover`, adjacent `<stem>.<ext>`) vs. directory covers (`cover.<ext>`, `folder.<ext>`). Nearest directory wins, then exact season before open, then kind. |
| **Font Registry** | Transactional font deduplicator (`fonts.rs`) using lazy size-indexed BLAKE2b hashing and RAII `FontClaimsGuard` to avoid duplicate extraction and race conditions. |
| **Sidecar** | Per-video extract output (subtitle, chapters, cover) placed beside the output video; distinct from shared Extracted Fonts. |
| **Inspection Manifest** | Preflight inventory of media items, track metadata, inspection errors, and release-level subtitle candidates within the Input Directory. Its audio summary describes all source audio tracks. |
| **Selected Audio Track** | The single source audio track chosen for a Remux episode. The engine transcodes FLAC to Opus and copies other codecs unchanged. |
| **Batch Request** | Canonical execution contract (`request.rs`) resolved via `BatchRequest::resolve` into `PipelineConfig` and `EffectiveSettings`. |
| **Preset Profile** | Named audio encode bundle (`balanced`, `fast`, `hifi`, `custom` — bitrate + complexity), decoupled from hardware concurrency. |
| **Effective Settings** | The batch’s resolved worker count, I/O limit, decoder thread count, bitrate, and encoder complexity. The bitrate is the Requested Opus Bitrate before any per-track cap. |
| **Requested Opus Bitrate** | The batch-wide Opus target set by the preset or a manual override. |
| **Effective Opus Bitrate** | The encoder target for a selected FLAC track, capped at 256k per channel. When the channel count is unknown, the requested bitrate applies. |
| **Track Assignment** | 1:1 human subtitle override pairing one `ItemId` with one standalone subtitle file, with optional language, title, and `offset_ms` (`Some(0)` suppresses the batch default). A media container is never a valid choice, even when it holds a subtitle track. |
| **Selected Items** | Ordered subset of discovered videos (`ItemId`s) restricting and sequencing execution and `--plan` output. |
| **Batch Pipeline** | Bounded Tokio execution engine (`pipeline.rs`) with global `workers` concurrency and an `io_jobs` semaphore gating mux/extract/promotion. |
| **Item Outcome** | Closed terminal item status: `completed`, `skipped`, `error`, `cancelled`, `planned`. |
| **Job Event** | Typed lifecycle event (`BatchStart`, `ItemStart`, `ItemProgress`, `ItemComplete`, `BatchComplete`), carrying monotonic `duration_sec` on completion. |
| **Log Channel / Engine Diagnostics** | Typed user-facing run lines (`LogLine` + `LogKind`) vs. `tracing` internal diagnostics (`warn` default, `RUST_LOG` override). |
| **Media Tool** | External child process (`mkvmerge`, `mkvextract`, `ffmpeg`) invoked exclusively via `MediaToolRunner` with `kill_on_drop(true)`. |
| **Fallback Inspector** | Async `mkvmerge -J` probe used when native EBML parsing fails. |
