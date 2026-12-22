//! Per-mode Settings Draft: holds form values as typed until Run builds a `BatchRequest`.

use crate::queue::Direction;
use mkv_core::language::LanguagePreferences;
use mkv_core::pipeline::PipelineMode;
use mkv_core::preset::require_preset;
use mkv_core::request::{
    seconds_to_ms, BatchRequest, EffectiveSettings, COMPLEXITY_RANGE, DEFAULT_PRESET_ID,
    FFMPEG_THREADS_RANGE, IO_JOBS_RANGE, WORKERS_RANGE,
};
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::str::FromStr;

const CUSTOM_PRESET: &str = "custom";

/// One mode's settings form. Remux-only fields are `None` in extract mode.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsDraft {
    pub input_dir: String,
    pub out_dir: String,
    pub fonts_dir: String,
    pub assets_dir: Option<String>,
    pub preset: Option<String>,
    pub bitrate: Option<String>,
    pub complexity: Option<String>,
    /// Seconds.
    pub sub_offset: Option<String>,
    pub workers: String,
    pub io_jobs: String,
    pub ffmpeg_threads: Option<String>,
    pub dry_run: bool,
    pub no_cache: bool,
    /// Field name flagged by the last failed Run; cleared on next edit of that field or next Run.
    pub invalid: Option<&'static str>,
}

pub type DraftError = (&'static str, String);

/// Partial update for `Intent::EditDraft`; omitted fields are left untouched.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DraftChanges {
    pub input_dir: Option<String>,
    pub out_dir: Option<String>,
    pub fonts_dir: Option<String>,
    pub assets_dir: Option<String>,
    pub bitrate: Option<String>,
    pub complexity: Option<String>,
    pub sub_offset: Option<String>,
    pub workers: Option<String>,
    pub io_jobs: Option<String>,
    pub ffmpeg_threads: Option<String>,
    pub dry_run: Option<bool>,
    pub no_cache: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepField {
    SubOffset,
    Workers,
    IoJobs,
    FfmpegThreads,
}

fn replace<T: PartialEq>(field: &mut T, value: Option<T>) -> bool {
    match value {
        Some(value) if *field != value => {
            *field = value;
            true
        }
        _ => false,
    }
}

impl SettingsDraft {
    pub fn new(mode: PipelineMode) -> Self {
        let remux = mode == PipelineMode::Remux;
        let preset = remux
            .then(|| require_preset(DEFAULT_PRESET_ID).expect("the default preset is built in"));
        Self {
            input_dir: String::new(),
            out_dir: String::new(),
            fonts_dir: String::new(),
            assets_dir: remux.then(String::new),
            bitrate: preset.as_ref().map(|p| p.bitrate.clone()),
            complexity: preset.as_ref().map(|p| p.complexity.to_string()),
            preset: preset.map(|p| p.id),
            sub_offset: remux.then(|| "0".into()),
            workers: String::new(),
            io_jobs: String::new(),
            ffmpeg_threads: remux.then(String::new),
            dry_run: false,
            no_cache: false,
            invalid: None,
        }
    }

    pub fn edit(&mut self, changes: DraftChanges) -> Result<bool, String> {
        let DraftChanges {
            input_dir,
            out_dir,
            fonts_dir,
            assets_dir,
            bitrate,
            complexity,
            sub_offset,
            workers,
            io_jobs,
            ffmpeg_threads,
            dry_run,
            no_cache,
        } = changes;
        let edited = |field: &str| match field {
            "input_dir" => input_dir.is_some(),
            "sub_offset" => sub_offset.is_some(),
            "complexity" => complexity.is_some(),
            "workers" => workers.is_some(),
            "io_jobs" => io_jobs.is_some(),
            "ffmpeg_threads" => ffmpeg_threads.is_some(),
            _ => false,
        };
        let unflag = self.invalid.is_some_and(edited);
        let complexity = complexity.as_deref().map(clamp_complexity);
        let encode = (self.bitrate.clone(), self.complexity.clone());
        let remux_only = [
            ("assets_dir", &mut self.assets_dir, assets_dir),
            ("bitrate", &mut self.bitrate, bitrate),
            ("complexity", &mut self.complexity, complexity),
            ("sub_offset", &mut self.sub_offset, sub_offset),
            ("ffmpeg_threads", &mut self.ffmpeg_threads, ffmpeg_threads),
        ];
        if let Some((name, ..)) = remux_only
            .iter()
            .find(|(_, field, value)| field.is_none() && value.is_some())
        {
            return Err(format!("Extract has no {name} setting."));
        }

        let mut changed = unflag;
        if unflag {
            self.invalid = None;
        }
        for (_, field, value) in remux_only {
            if let Some(field) = field {
                changed |= replace(field, value);
            }
        }
        for (field, value) in [
            (&mut self.input_dir, input_dir),
            (&mut self.out_dir, out_dir),
            (&mut self.fonts_dir, fonts_dir),
            (&mut self.workers, workers),
            (&mut self.io_jobs, io_jobs),
        ] {
            changed |= replace(field, value);
        }
        changed |= replace(&mut self.dry_run, dry_run);
        changed |= replace(&mut self.no_cache, no_cache);
        if (&self.bitrate, &self.complexity) != (&encode.0, &encode.1) {
            self.preset = Some(CUSTOM_PRESET.into());
        }
        Ok(changed)
    }

    pub fn set_preset(&mut self, id: &str) -> Result<bool, String> {
        let Some(preset) = self.preset.as_mut() else {
            return Err("Preset Profiles are for remux only.".into());
        };
        let profile = require_preset(id)?;
        let mut changed = replace(preset, Some(profile.id.clone()));
        if profile.id != CUSTOM_PRESET {
            let bitrate = Some(profile.bitrate);
            let complexity = Some(profile.complexity.to_string());
            changed |= self.bitrate != bitrate || self.complexity != complexity;
            self.bitrate = bitrate;
            self.complexity = complexity;
            if self.invalid == Some("complexity") {
                self.invalid = None;
                changed = true;
            }
        }
        Ok(changed)
    }

    pub fn step(
        &mut self,
        field: StepField,
        direction: Direction,
        defaults: &EffectiveSettings,
    ) -> Result<bool, String> {
        let bounds =
            |range: RangeInclusive<usize>| Some((*range.start() as f64, *range.end() as f64));
        let (current, step, bounds, auto) = match field {
            StepField::SubOffset => (self.sub_offset.as_deref(), 0.5, None, None),
            StepField::Workers => (
                Some(self.workers.as_str()),
                1.0,
                bounds(WORKERS_RANGE),
                Some(defaults.workers),
            ),
            StepField::IoJobs => (
                Some(self.io_jobs.as_str()),
                1.0,
                bounds(IO_JOBS_RANGE),
                Some(defaults.io_jobs),
            ),
            StepField::FfmpegThreads => (
                self.ffmpeg_threads.as_deref(),
                1.0,
                bounds(FFMPEG_THREADS_RANGE),
                None,
            ),
        };
        let sign = match direction {
            Direction::Up => 1.0,
            Direction::Down => -1.0,
        };
        let value = next_step_value(
            current.unwrap_or_default(),
            auto.map(|v| v as f64),
            sign * step,
            bounds,
        )
        .to_string();
        let mut changes = DraftChanges::default();
        *match field {
            StepField::SubOffset => &mut changes.sub_offset,
            StepField::Workers => &mut changes.workers,
            StepField::IoJobs => &mut changes.io_jobs,
            StepField::FfmpegThreads => &mut changes.ffmpeg_threads,
        } = Some(value);
        self.edit(changes)
    }

    pub(crate) fn preview_assets_dir(&self) -> &str {
        self.assets_dir.as_deref().unwrap_or_default().trim()
    }

    pub(crate) fn preview_bitrate(&self) -> &str {
        self.bitrate.as_deref().unwrap_or_default().trim()
    }

    pub fn request(
        &self,
        mode: PipelineMode,
        languages: &LanguagePreferences,
    ) -> Result<BatchRequest, DraftError> {
        let input_dir = self.input_dir.trim();
        if input_dir.is_empty() {
            return Err(("input_dir", "Input directory is required.".into()));
        }
        let default_sub_offset_ms = match text(self.sub_offset.as_deref()) {
            None => None,
            Some(raw) => match raw.parse().ok().and_then(seconds_to_ms) {
                Some(ms) => Some(ms),
                None => {
                    return Err((
                        "sub_offset",
                        format!(
                            "Invalid sub-offset value '{raw}': must be a number of seconds within range."
                        ),
                    ));
                }
            },
        };
        let path = |value: Option<&str>| text(value).map(PathBuf::from);
        Ok(BatchRequest {
            languages: match mode {
                PipelineMode::Remux => languages.clone(),
                PipelineMode::Extract => LanguagePreferences {
                    subtitle: languages.subtitle.clone(),
                    ..Default::default()
                },
            },
            mode,
            input_dir: input_dir.into(),
            out_dir: path(Some(&self.out_dir)),
            fonts_dir: path(Some(&self.fonts_dir)),
            assets_dir: path(self.assets_dir.as_deref()),
            preset: self.preset.clone(),
            bitrate: text(self.bitrate.as_deref()).map(str::to_string),
            complexity: whole(
                self.complexity.as_deref(),
                "complexity",
                "encoder complexity",
            )?,
            workers: whole(Some(&self.workers), "workers", "workers")?,
            io_jobs: whole(Some(&self.io_jobs), "io_jobs", "Disk I/O")?,
            ffmpeg_threads: whole(
                self.ffmpeg_threads.as_deref(),
                "ffmpeg_threads",
                "FFmpeg threads",
            )?,
            default_sub_offset_ms,
            dry_run: Some(self.dry_run),
            no_cache: Some(self.no_cache),
            assignments: None,
            selected_items: None,
        })
    }
}

fn next_step_value(
    current: &str,
    auto: Option<f64>,
    delta: f64,
    bounds: Option<(f64, f64)>,
) -> f64 {
    let start = current
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .or(auto)
        .unwrap_or(0.0);
    let mut value = start + delta;
    if let Some((min, max)) = bounds {
        value = value.clamp(min, max);
    }
    ((value * 1_000_000.0).round() / 1_000_000.0) + 0.0
}

fn clamp_complexity(raw: &str) -> String {
    let (min, max) = (*COMPLEXITY_RANGE.start(), *COMPLEXITY_RANGE.end());
    raw.trim()
        .parse::<i64>()
        .map_or(min, |v| v.clamp(i64::from(min), i64::from(max)) as u32)
        .to_string()
}

fn text(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn whole<T: FromStr>(
    value: Option<&str>,
    field: &'static str,
    label: &str,
) -> Result<Option<T>, DraftError> {
    text(value)
        .map(|raw| {
            raw.parse().map_err(|_| {
                (
                    field,
                    format!("Invalid {label} value '{raw}': must be a whole number."),
                )
            })
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remux() -> SettingsDraft {
        SettingsDraft::new(PipelineMode::Remux)
    }

    fn typed(changes: DraftChanges) -> SettingsDraft {
        let mut draft = remux();
        draft
            .edit(DraftChanges {
                input_dir: Some(" /anime ".into()),
                ..changes
            })
            .unwrap();
        draft
    }

    #[test]
    fn test_draft_edit_presets_and_extract_restrictions() {
        let mut draft = remux();
        assert_eq!(draft.preset.as_deref(), Some("balanced"));
        assert_eq!(draft.bitrate.as_deref(), Some("192k"));
        assert_eq!(draft.complexity.as_deref(), Some("5"));

        // Editing encode switches preset to custom; clamping keeps complexity in range.
        assert_eq!(
            draft.edit(DraftChanges {
                bitrate: Some("256k".into()),
                complexity: Some("99".into()),
                ..Default::default()
            }),
            Ok(true)
        );
        assert_eq!(draft.preset.as_deref(), Some("custom"));
        assert_eq!(draft.complexity.as_deref(), Some("10"));

        // Applying a preset updates bitrate & complexity; custom only relabels.
        assert_eq!(draft.set_preset("hifi"), Ok(true));
        assert_eq!(draft.bitrate.as_deref(), Some("320k"));
        assert_eq!(draft.set_preset("custom"), Ok(true));
        assert_eq!(draft.bitrate.as_deref(), Some("320k"));
        assert!(draft.set_preset("unknown").is_err());

        // Extract rejects remux-only fields all-or-none.
        let mut extract = SettingsDraft::new(PipelineMode::Extract);
        assert!(extract.set_preset("fast").is_err());
        assert!(extract
            .edit(DraftChanges {
                out_dir: Some("/out".into()),
                ffmpeg_threads: Some("2".into()),
                ..Default::default()
            })
            .is_err());
        assert!(extract.out_dir.is_empty());
    }

    #[test]
    fn test_request_parsing_and_invalid_flag_clearing() {
        let draft = typed(DraftChanges {
            out_dir: Some(" /out ".into()),
            fonts_dir: Some("  ".into()),
            bitrate: Some(" 256k ".into()),
            complexity: Some(" 8 ".into()),
            sub_offset: Some(" 1.5 ".into()),
            workers: Some("6".into()),
            io_jobs: Some("0".into()),
            ffmpeg_threads: Some("4".into()),
            no_cache: Some(true),
            ..Default::default()
        });
        let req = draft
            .request(PipelineMode::Remux, &LanguagePreferences::default())
            .unwrap();
        assert_eq!(req.input_dir, PathBuf::from("/anime"));
        assert_eq!(req.out_dir, Some(PathBuf::from("/out")));
        assert_eq!(req.fonts_dir, None);
        assert_eq!(req.default_sub_offset_ms, Some(1500));
        assert_eq!((req.workers, req.io_jobs), (Some(6), Some(0)));

        // Missing input dir or bad numbers fail with field name.
        assert_eq!(
            remux()
                .request(PipelineMode::Remux, &LanguagePreferences::default())
                .unwrap_err()
                .0,
            "input_dir"
        );
        assert_eq!(
            typed(DraftChanges {
                sub_offset: Some("abc".into()),
                ..Default::default()
            })
            .request(PipelineMode::Remux, &LanguagePreferences::default())
            .unwrap_err()
            .0,
            "sub_offset"
        );
        let mut bad = typed(DraftChanges {
            workers: Some("2.5".into()),
            ..Default::default()
        });
        assert_eq!(
            bad.request(PipelineMode::Remux, &LanguagePreferences::default())
                .unwrap_err()
                .0,
            "workers"
        );

        bad.invalid = Some("workers");
        bad.edit(DraftChanges {
            io_jobs: Some("2".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(bad.invalid, Some("workers"));
        bad.edit(DraftChanges {
            workers: Some("2".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(bad.invalid, None);
    }

    #[test]
    fn test_step_uses_auto_defaults_and_clamps_ranges() {
        let defaults = EffectiveSettings {
            workers: 4,
            io_jobs: 2,
            ffmpeg_threads: 0,
            bitrate: "192k".into(),
            complexity: 5,
        };
        let mut draft = remux();
        draft
            .step(StepField::Workers, Direction::Up, &defaults)
            .unwrap();
        assert_eq!(draft.workers, "5");
        draft
            .step(StepField::SubOffset, Direction::Down, &defaults)
            .unwrap();
        assert_eq!(draft.sub_offset.as_deref(), Some("-0.5"));
        draft
            .step(StepField::SubOffset, Direction::Up, &defaults)
            .unwrap();
        assert_eq!(draft.sub_offset.as_deref(), Some("0"));
        draft
            .step(StepField::FfmpegThreads, Direction::Down, &defaults)
            .unwrap();
        assert_eq!(draft.ffmpeg_threads.as_deref(), Some("1"));
    }
}
