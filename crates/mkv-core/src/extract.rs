//! Track, font, chapter, and cover extraction using mkvextract.

use std::path::{Path, PathBuf};

use crate::domain::{
    lang_mkv_tag, parse_episode, promote_file, resolve_output_dir, safe_filename,
    select_best_subtitle_track, EpisodeInfo, MkvTrack, COVER_EXTENSIONS, SUBPROCESS_TIMEOUT,
};
use crate::fonts::{FontClaimsGuard, FontPromotion, FontRegistry};
use crate::log_line::LogLine;
use crate::media_tool::{self, MediaTool, MediaToolRunner};
use crate::scan::{path_ext_lower, InspectedVideo, ParsedFile};

#[derive(Debug, Default, Clone)]
pub struct ExtractSummary {
    pub extracted_sub: Option<PathBuf>,
    pub extracted_chapters: Option<PathBuf>,
    pub extracted_cover: Option<PathBuf>,
    pub extracted_fonts: usize,
    pub log: Vec<LogLine>,
}

/// Why [`extract_mkv_file`] failed.
///
/// `log` holds the item's log lines when the failure came after a successful `mkvextract` (exit 0
/// or 1), from promoting the subtitle Sidecar: the remaining chapters, cover, and Extracted Fonts
/// were still promoted and logged. Any failure before `mkvextract` succeeds leaves it empty.
#[derive(Debug)]
pub struct ExtractError {
    pub message: String,
    pub log: Vec<LogLine>,
}

impl ExtractError {
    fn pre_promotion(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            log: Vec::new(),
        }
    }
}

impl std::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ExtractError {}

/// The directory `file`'s Sidecars are extracted to: its mirrored directory under `out_dir`, or
/// beside its source without one. The destination check and the run both take it from here.
pub(crate) fn extract_output_dir(
    file: &ParsedFile,
    input_dir: &Path,
    out_dir: Option<&Path>,
) -> PathBuf {
    resolve_output_dir(&file.path, input_dir, out_dir)
}

/// Stem shared by extracted subtitle and chapter files: `{stem}_{EpLabel}{ep}` when the
/// episode parses, otherwise the bare file stem.
fn sidecar_stem(file_stem: &str, parsed: Option<&EpisodeInfo>) -> String {
    match parsed {
        Some(info) => format!("{file_stem}_{}{}", info.ep_type.label(), info.ep),
        None => file_stem.to_string(),
    }
}

const EXTRACTABLE_SUBTITLES: [&str; 2] = ["s_text/ass", "s_text/ssa"];

/// Whether Extract can keep this subtitle track.
pub fn is_extractable_subtitle(track: &MkvTrack) -> bool {
    let codec = track.properties.codec_id.as_deref().unwrap_or_default();
    EXTRACTABLE_SUBTITLES.contains(&codec.to_lowercase().as_str())
}

/// Picks the best ASS or SSA subtitle track for extraction and computes its output path.
pub fn select_subtitle_for_extraction(
    inspected: &InspectedVideo,
    file_stem: &str,
    file_dir: &Path,
    parsed: Option<&EpisodeInfo>,
    preferred: Option<&str>,
) -> Option<(u32, PathBuf)> {
    let supported = EXTRACTABLE_SUBTITLES.map(String::from).into();
    let (track_id, language) =
        select_best_subtitle_track(inspected.tracks(), Some(&supported), preferred)?;

    let stem = sidecar_stem(file_stem, parsed);
    let safe_lang = safe_filename(lang_mkv_tag(&language));
    let sub_path = file_dir.join(format!("{stem}_{safe_lang}_track{track_id}.ass"));
    Some((track_id, sub_path))
}

/// Whether mkvextract left a non-empty regular file at `path`.
fn has_content(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

/// Promotes an artifact whose failure must not fail the file: a failed promotion is logged
/// as a warning and yields `None`.
fn promote_optional(
    staged: &Path,
    final_path: PathBuf,
    label: &str,
    log: &mut Vec<LogLine>,
) -> Option<PathBuf> {
    if !has_content(staged) {
        return None;
    }
    match promote_file(staged, &final_path) {
        Ok(()) => {
            log.push(LogLine::note(format!(
                "   -> {label}: {}",
                final_path.display()
            )));
            Some(final_path)
        }
        Err(e) => {
            log.push(LogLine::warning(format!(
                "   -> WARNING: Failed to promote {} to '{}': {e}",
                label.to_ascii_lowercase(),
                final_path.display()
            )));
            None
        }
    }
}

/// Extracts best-match subtitles, chapters, cover images, and new fonts from an MKV file with
/// one `mkvextract` run through `runner`.
///
/// Any failure before `mkvextract` succeeds returns `Err` with an empty `log`, promotes nothing,
/// and releases all font claims on drop. Once it succeeds (exit 0 or 1), every staged artifact is
/// attempted: a failed chapters, cover, or Extracted Font promotion logs a warning and the item
/// completes; a failed subtitle Sidecar promotion still promotes the rest, then returns `Err` with
/// the item's log lines.
pub async fn extract_mkv_file(
    mkv_path: &Path,
    inspected: &InspectedVideo,
    font_registry: &FontRegistry,
    out_dir: Option<&Path>,
    preferred: Option<&str>,
    on_progress: Option<&(dyn Fn(f64) + Send + Sync)>,
    runner: &dyn MediaToolRunner,
) -> Result<ExtractSummary, ExtractError> {
    let mut summary = ExtractSummary {
        log: vec![LogLine::step(format!("Processing: {}", mkv_path.display()))],
        ..Default::default()
    };

    let file_stem = mkv_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "video".to_string());
    let dest_dir = out_dir.unwrap_or_else(|| mkv_path.parent().unwrap_or(Path::new(".")));
    if let Err(e) = std::fs::create_dir_all(dest_dir) {
        return Err(ExtractError::pre_promotion(format!(
            "Failed to create destination directory '{}': {e}",
            dest_dir.display()
        )));
    }

    let parsed = parse_episode(&file_stem);
    let chapter_stem = sidecar_stem(&file_stem, parsed.as_ref());
    let sub_target =
        select_subtitle_for_extraction(inspected, &file_stem, dest_dir, parsed.as_ref(), preferred);
    let chapter_target = inspected
        .has_chapters()
        .then(|| dest_dir.join(format!("{chapter_stem}_chapters.xml")));

    let cover_target = inspected.cover_attachment().and_then(|cover| {
        let ext = cover
            .file_name
            .as_deref()
            .map(|f| path_ext_lower(Path::new(f)))
            .filter(|e| COVER_EXTENSIONS.contains(&e.as_str()))
            .unwrap_or_else(|| ".jpg".to_string());
        let final_cover = dest_dir.join(format!("{file_stem}_cover{ext}"));
        if final_cover.exists() {
            None
        } else {
            cover.id.map(|id| (id, final_cover))
        }
    });

    let mut font_claims = FontClaimsGuard::new(font_registry);
    for attachment in inspected.font_attachments() {
        if let (Some(id), Some(file_name)) = (attachment.id, attachment.file_name.as_ref()) {
            let size = attachment.size.unwrap_or(0);
            if let Some(claim) = font_registry.claim(file_name, size) {
                font_claims.push(id, claim);
            }
        }
    }

    let has_work = sub_target.is_some()
        || chapter_target.is_some()
        || cover_target.is_some()
        || !font_claims.is_empty();
    if !has_work {
        summary.log.push(LogLine::note(
            "   -> No tracks, chapters, covers, or new fonts to extract.",
        ));
        return Ok(summary);
    }

    // Subtitle, chapter, and cover staging lives here, so dropping it removes any unpromoted
    // staged files (on early pre-promotion errors or after a failed subtitle promotion);
    // font staging is released by the `FontClaimsGuard`.
    let temp_dir = tempfile::Builder::new()
        .prefix(".tmp_extract_")
        .tempdir_in(dest_dir)
        .map_err(|e| {
            ExtractError::pre_promotion(format!(
                "Failed to create temporary extraction directory: {e}"
            ))
        })?;

    let mut extract_args = vec![mkv_path.to_string_lossy().into_owned()];
    let stage_target = |path: &Path| temp_dir.path().join(path.file_name().unwrap());

    let mut staged_sub: Option<(PathBuf, PathBuf)> = None;
    if let Some((tid, final_path)) = &sub_target {
        let staged = stage_target(final_path);
        extract_args.push("tracks".into());
        extract_args.push(format!("{tid}:{}", staged.display()));
        staged_sub = Some((staged, final_path.clone()));
    }

    let mut staged_chapters: Option<(PathBuf, PathBuf)> = None;
    if let Some(final_path) = &chapter_target {
        let staged = stage_target(final_path);
        extract_args.push("chapters".into());
        extract_args.push(staged.to_string_lossy().into_owned());
        staged_chapters = Some((staged, final_path.clone()));
    }

    let mut staged_cover: Option<(PathBuf, PathBuf)> = None;
    if cover_target.is_some() || !font_claims.is_empty() {
        extract_args.push("attachments".into());
        if let Some((aid, final_path)) = &cover_target {
            let staged = stage_target(final_path);
            extract_args.push(format!("{aid}:{}", staged.display()));
            staged_cover = Some((staged, final_path.clone()));
        }
        for (aid, claim) in font_claims.claims() {
            extract_args.push(format!("{aid}:{}", claim.staging_path.display()));
        }
    }

    let output = media_tool::run(
        runner,
        MediaTool::Mkvextract,
        &extract_args,
        SUBPROCESS_TIMEOUT,
        on_progress,
    )
    .await
    .map_err(ExtractError::pre_promotion)?;
    summary.log.extend(output.warning_log_line());

    let mut sub_error: Option<String> = None;
    if let Some((staged, final_path)) = staged_sub {
        if has_content(&staged) {
            match promote_file(&staged, &final_path) {
                Ok(()) => {
                    summary.log.push(LogLine::note(format!(
                        "   -> Subtitle: {}",
                        final_path.display()
                    )));
                    summary.extracted_sub = Some(final_path);
                }
                Err(e) => {
                    sub_error = Some(format!(
                        "Failed to promote subtitle to '{}': {e}",
                        final_path.display()
                    ));
                }
            }
        }
    }

    if let Some((staged, final_path)) = staged_chapters {
        summary.extracted_chapters =
            promote_optional(&staged, final_path, "Chapters", &mut summary.log);
    }

    if let Some((staged, final_path)) = staged_cover {
        summary.extracted_cover = promote_optional(&staged, final_path, "Cover", &mut summary.log);
    }

    while let Some((_, mut claim)) = font_claims.pop() {
        match font_registry.promote(&mut claim) {
            FontPromotion::Promoted(_) => summary.extracted_fonts += 1,
            FontPromotion::Duplicate => {}
            FontPromotion::Failed(reason) => summary.log.push(LogLine::warning(format!(
                "   -> WARNING: Font '{}' was not saved: {reason}",
                claim.name()
            ))),
        }
    }

    if summary.extracted_fonts > 0 {
        summary.log.push(LogLine::note(format!(
            "   -> Extracted {} new font(s).",
            summary.extracted_fonts
        )));
    }

    if let Some(message) = sub_error {
        return Err(ExtractError {
            message,
            log: summary.log,
        });
    }

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_line::LogKind;

    /// A failed promotion is a warning, not an error: the file still completes.
    #[test]
    fn promote_optional_logs_a_failed_promotion_as_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged.xml");
        std::fs::write(&staged, b"<Chapters/>").unwrap();
        // The destination's parent is a regular file, so the promotion cannot create it.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"").unwrap();
        let final_path = blocker.join("Show - 01.xml");

        let mut log = Vec::new();
        assert_eq!(
            promote_optional(&staged, final_path.clone(), "Chapters", &mut log),
            None
        );
        let [line] = log.as_slice() else {
            panic!("expected one log line: {log:?}");
        };
        assert_eq!(line.kind, LogKind::Warning);
        let prefix = format!(
            "   -> WARNING: Failed to promote chapters to '{}': ",
            final_path.display()
        );
        assert!(line.text.starts_with(&prefix), "{line:?}");
    }
}
