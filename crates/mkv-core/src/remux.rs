//! Remux track selection, Media Tool arguments, and execution of one planned job.

use std::path::{Path, PathBuf};

use tokio::sync::Semaphore;

use crate::domain::{
    cover_mime, lang_label, promote_file, select_audio_track, AudioTrack, SUBPROCESS_TIMEOUT,
};
use crate::fonts::FontInfo;
use crate::language::LanguagePreferences;
use crate::log_line::{LogKind, LogLine};
use crate::media_tool::{self, MediaTool, MediaToolRunner};
use crate::request::bitrate_bps;
use crate::scan::{path_ext_lower, InspectedVideo};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedJob {
    pub video: PathBuf,
    pub video_name: String,
    pub output_file: PathBuf,
    pub subtitle_file: Option<PathBuf>,
    pub subtitle_label: String,
    pub subtitle_mkv_lang: String,
    pub chapter_file: Option<PathBuf>,
    /// Warning text for same-directory chapter files ignored in favor of `chapter_file`, logged
    /// as a warning line right after "Processing:" (after the "[DRY-RUN]" line in a dry run).
    pub chapter_warning: Option<String>,
    pub cover_file: Option<PathBuf>,
    pub embedded_sub_id: Option<u32>,
    pub use_source_fonts: bool,
    pub custom_offset_ms: Option<i64>,
    pub custom_language: Option<String>,
    pub custom_title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackSelection {
    pub video_id: Option<u32>,
    pub video_lang: Option<String>,
    pub audio_id: Option<u32>,
    pub audio_index: usize,
    pub audio_codec: String,
    pub audio_lang: String,
    pub audio_name: String,
    /// The audio track's channel count; 0 when the source does not say.
    pub audio_channels: u32,
    pub source_cover_id: Option<u32>,
    pub source_font_ids: Vec<u32>,
}

/// Selects the audio track Remux will keep for `inspected`.
pub(crate) fn select_remux_audio(
    inspected: &InspectedVideo,
    preferred: Option<&str>,
) -> Option<AudioTrack> {
    let video_pos = u32::try_from(inspected.video_track_pos()).unwrap_or(0);
    select_audio_track(&inspected.audio_tracks(), video_pos, preferred)
}

/// Selects the video and audio tracks and the source cover and font attachments of an MKV.
pub fn select_tracks(
    inspected: &InspectedVideo,
    languages: &LanguagePreferences,
) -> TrackSelection {
    let source_cover_id = inspected.cover_attachment().and_then(|c| c.id);
    let source_font_ids: Vec<u32> = inspected
        .font_attachments()
        .iter()
        .filter_map(|att| att.id)
        .collect();

    let video_id = inspected.video_track().and_then(|v| v.id);
    let audio = select_remux_audio(inspected, languages.audio.as_deref());

    let audio_id = audio.as_ref().map(|a| a.id);
    let (audio_index, audio_codec, audio_lang, audio_name, audio_channels) = match audio {
        Some(a) => (a.audio_idx, a.codec, a.lang, a.name, a.channels),
        None => (0, String::new(), String::new(), String::new(), 0),
    };

    TrackSelection {
        video_id,
        video_lang: languages.video.clone(),
        audio_id,
        audio_index,
        audio_codec,
        audio_lang,
        audio_name,
        audio_channels,
        source_cover_id,
        source_font_ids,
    }
}

/// Whether a Matroska audio codec ID is FLAC (transcoded to Opus during Remux).
pub fn is_flac_audio_codec(codec: &str) -> bool {
    codec.eq_ignore_ascii_case("A_FLAC")
}

/// libopus's ceiling per channel, in bits per second: ffmpeg refuses a higher `-b:a`
/// ("between 500 and 256000" for mono).
const OPUS_MAX_BPS_PER_CHANNEL: u64 = 256_000;

/// The `-b:a` to encode a `channels`-channel track at: `requested` (a valid bitrate, see
/// `is_valid_bitrate`), capped at libopus's ceiling for that many channels, so a 320k preset
/// still encodes a mono track (at 256k). `None` when `requested` fits, or the channel count
/// is unknown (0).
pub fn capped_opus_bitrate(requested: &str, channels: u32) -> Option<String> {
    let bps = bitrate_bps(requested)?;
    let max = OPUS_MAX_BPS_PER_CHANNEL * u64::from(channels);
    (channels > 0 && bps > max).then(|| format!("{}k", max / 1_000))
}

/// `--sync <track_id>:<offset_ms>`, or nothing for a zero offset.
///
/// The one zero guard for both subtitle branches: it makes a Track Assignment's explicit
/// `offset_ms = 0` mean unshifted (ADR-0012).
fn format_sync_args(track_id: u32, offset_ms: i64) -> Vec<String> {
    if offset_ms != 0 {
        vec!["--sync".to_string(), format!("{track_id}:{offset_ms}")]
    } else {
        Vec::new()
    }
}

// mkvmerge assumes English if the source omits both language elements.
fn preserve_unknown(args: &mut Vec<String>, id: u32, language: &str) {
    if language.is_empty() || language.eq_ignore_ascii_case("und") {
        args.extend(["--language".into(), format!("{id}:und")]);
    }
}

/// Builds the `mkvmerge` arguments.
///
/// The kept subtitle and audio tracks are marked default whatever flags the source gave them.
/// The video track's flags and an embedded subtitle's forced flag stay as the source has them.
///
/// `default_sub_offset_ms` applies to an embedded subtitle, and to an external one whose
/// `custom_offset_ms` is `None`. A custom offset replaces it, never adds to it.
pub fn build_mkvmerge_args(
    job: &PlannedJob,
    selection: &TrackSelection,
    temp_opus: Option<&Path>,
    fonts: &FontInfo,
    output_path: &Path,
    default_sub_offset_ms: i64,
) -> Vec<String> {
    let mut args: Vec<String> = vec!["-o".to_string(), output_path.to_string_lossy().into_owned()];

    if job.chapter_file.is_some() {
        args.push("--no-chapters".to_string());
    }

    match (&job.subtitle_file, job.embedded_sub_id) {
        (None, Some(sid)) => {
            args.push("--subtitle-tracks".to_string());
            args.push(sid.to_string());
            args.push("--default-track-flag".to_string());
            args.push(format!("{sid}:yes"));
            preserve_unknown(&mut args, sid, &job.subtitle_mkv_lang);
            args.extend(format_sync_args(sid, default_sub_offset_ms));
        }
        _ => args.push("--no-subtitles".to_string()),
    }

    match (temp_opus, selection.audio_id) {
        (None, Some(audio_id)) => {
            args.push("--audio-tracks".to_string());
            args.push(audio_id.to_string());
            args.push("--default-track-flag".to_string());
            args.push(format!("{audio_id}:yes"));
            preserve_unknown(&mut args, audio_id, &selection.audio_lang);
        }
        _ => args.push("--no-audio".to_string()),
    }

    let mut keep_ids: Vec<u32> = Vec::new();
    if job.cover_file.is_none() {
        keep_ids.extend(selection.source_cover_id);
    }
    if job.use_source_fonts {
        keep_ids.extend(&selection.source_font_ids);
    }

    if !keep_ids.is_empty() {
        let ids_str = keep_ids
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(",");
        args.push("--attachments".to_string());
        args.push(ids_str);
    } else {
        args.push("--no-attachments".to_string());
    }

    if let Some(vid) = selection.video_id {
        args.push("--video-tracks".to_string());
        args.push(vid.to_string());
        if let Some(lang) = &selection.video_lang {
            args.extend(["--language".into(), format!("{vid}:{lang}")]);
        }
    } else {
        args.push("--no-video".to_string());
    }

    args.push(job.video.to_string_lossy().into_owned());

    if let Some(opus) = temp_opus {
        // ffmpeg copies the source chapters into the Ogg file, so without this the
        // output carries every chapter twice, or mixes them into an external chapter file.
        args.push("--no-chapters".to_string());
        args.extend(["--language".into(), format!("0:{}", selection.audio_lang)]);
        if !selection.audio_name.is_empty() {
            args.push("--track-name".to_string());
            args.push(format!("0:{}", selection.audio_name));
        }
        args.push("--default-track-flag".to_string());
        args.push("0:yes".to_string());
        args.push(opus.to_string_lossy().into_owned());
    }

    if let Some(sub_file) = &job.subtitle_file {
        // A custom offset replaces the default; `Some(0)` therefore emits no `--sync`.
        args.extend(format_sync_args(
            0,
            job.custom_offset_ms.unwrap_or(default_sub_offset_ms),
        ));

        let custom = job
            .custom_language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let lang = custom.unwrap_or(&job.subtitle_mkv_lang);
        args.extend(["--language".into(), format!("0:{lang}")]);

        let title = job
            .custom_title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            .or_else(|| custom.map(lang_label))
            .unwrap_or(&job.subtitle_label);
        if !title.is_empty() {
            args.push("--track-name".to_string());
            args.push(format!("0:{title}"));
        }

        args.push("--default-track-flag".to_string());
        args.push("0:yes".to_string());
        args.push(sub_file.to_string_lossy().into_owned());
    }

    if let Some(chapter_file) = &job.chapter_file {
        args.push("--chapters".to_string());
        args.push(chapter_file.to_string_lossy().into_owned());
    }

    if let Some(cover_file) = &job.cover_file {
        let ext = path_ext_lower(cover_file);
        let mime = cover_mime(&ext).unwrap_or("image/jpeg");
        args.push("--attachment-name".to_string());
        args.push(format!("cover{ext}"));
        args.push("--attachment-mime-type".to_string());
        args.push(mime.to_string());
        args.push("--attach-file".to_string());
        args.push(cover_file.to_string_lossy().into_owned());
    }

    args.extend_from_slice(&fonts.args);
    args
}

/// Builds the `ffmpeg` arguments that transcode the selected audio track to Opus.
///
/// `-threads` sits before `-i`, making it an input option that caps the FLAC decoder's threads.
/// Nothing after `-i` sets encoder threads, and libopus is single-threaded, so each transcode
/// encodes on about one core whatever `ffmpeg_threads` is (ADR-0013).
pub fn build_ffmpeg_args(
    video: &Path,
    audio_index: usize,
    temp_opus: &Path,
    opus_bitrate: &str,
    complexity: u32,
    ffmpeg_threads: usize,
) -> Vec<String> {
    vec![
        "-y".to_string(),
        "-analyzeduration".to_string(),
        "0".to_string(),
        "-probesize".to_string(),
        "1M".to_string(),
        "-v".to_string(),
        "warning".to_string(),
        "-threads".to_string(),
        ffmpeg_threads.to_string(),
        "-i".to_string(),
        video.to_string_lossy().into_owned(),
        "-map".to_string(),
        format!("0:a:{audio_index}"),
        "-c:a".to_string(),
        "libopus".to_string(),
        "-b:a".to_string(),
        opus_bitrate.to_string(),
        "-vbr".to_string(),
        "on".to_string(),
        "-compression_level".to_string(),
        complexity.to_string(),
        "-application".to_string(),
        "audio".to_string(),
        temp_opus.to_string_lossy().into_owned(),
    ]
}

pub struct RemuxOptions<'a> {
    pub opus_bitrate: &'a str,
    pub complexity: u32,
    /// The FLAC decoder thread cap, passed to `build_ffmpeg_args` as `-threads` (ADR-0013).
    pub ffmpeg_threads: usize,
    pub default_sub_offset_ms: i64,
}

/// Executes audio transcoding (if required) and remuxing via `mkvmerge` into `job.output_file`,
/// returning the job's log lines. Both Media Tools run through `runner`.
pub async fn execute_remux_job(
    job: &PlannedJob,
    selection: &TrackSelection,
    fonts: &FontInfo,
    options: &RemuxOptions<'_>,
    on_progress: Option<&(dyn Fn(f64) + Send + Sync)>,
    io_semaphore: &Semaphore,
    runner: &dyn MediaToolRunner,
) -> Result<Vec<LogLine>, String> {
    let mut log = vec![LogLine::step(format!("Processing: {}", job.video_name))];
    log.extend(
        job.chapter_warning
            .as_deref()
            .map(media_tool::warning_log_line),
    );

    let output_file_name = job.output_file.file_name().ok_or_else(|| {
        format!(
            "Output path has no file name: {}",
            job.output_file.display()
        )
    })?;

    let out_dir = job.output_file.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(out_dir).map_err(|e| {
        format!(
            "Failed to create output directory '{}': {e}",
            out_dir.display()
        )
    })?;

    let scratch_dir = tempfile::Builder::new()
        .prefix(".tmp_remux_")
        .tempdir_in(out_dir)
        .map_err(|e| format!("Failed to create temporary remux directory: {e}"))?;

    let mut temp_opus_file: Option<PathBuf> = None;
    if selection.audio_id.is_some() && is_flac_audio_codec(&selection.audio_codec) {
        let temp_opus = scratch_dir.path().join("audio.opus");
        let capped = capped_opus_bitrate(options.opus_bitrate, selection.audio_channels);
        if let Some(capped) = &capped {
            log.push(LogLine::note(format!(
                "  Opus bitrate {} is over libopus's limit for {} channel(s); encoding at {capped}.",
                options.opus_bitrate,
                selection.audio_channels
            )));
        }
        let ffmpeg_args = build_ffmpeg_args(
            &job.video,
            selection.audio_index,
            &temp_opus,
            capped.as_deref().unwrap_or(options.opus_bitrate),
            options.complexity,
            options.ffmpeg_threads,
        );
        log.push(LogLine::note("  Transcoding audio to Opus with ffmpeg..."));
        media_tool::run(
            runner,
            MediaTool::Ffmpeg,
            &ffmpeg_args,
            SUBPROCESS_TIMEOUT,
            None,
        )
        .await
        .map_err(|e| format!("Audio transcode: {e}"))?;
        temp_opus_file = Some(temp_opus);
    }

    let temp_output = scratch_dir.path().join(output_file_name);
    let mkvmerge_args = build_mkvmerge_args(
        job,
        selection,
        temp_opus_file.as_deref(),
        fonts,
        &temp_output,
        options.default_sub_offset_ms,
    );
    // The transcode above holds only a worker slot; mkvmerge and the promotion below also
    // hold an I/O permit (ADR-0011).
    let _io_permit = io_semaphore
        .acquire()
        .await
        .map_err(|_| "I/O semaphore closed".to_string())?;

    log.push(LogLine::note("  Running mkvmerge..."));
    let output = media_tool::run(
        runner,
        MediaTool::Mkvmerge,
        &mkvmerge_args,
        SUBPROCESS_TIMEOUT,
        on_progress,
    )
    .await
    .inspect_err(|_| {
        let _ = std::fs::remove_file(&temp_output);
    })?;
    log.extend(output.warning_log_line());

    if !temp_output.metadata().is_ok_and(|m| m.len() > 0) {
        return Err("mkvmerge succeeded but output file was not created or is empty".into());
    }

    promote_file(&temp_output, &job.output_file)
        .map_err(|e| format!("Failed to promote remuxed file to final destination: {e}"))?;

    log.push(LogLine::new(
        LogKind::Succeeded,
        format!("  Completed -> {}", job.output_file.display()),
    ));
    Ok(log)
}
