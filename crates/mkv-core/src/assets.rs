//! Asset discovery, indexing, and resolution for Release Directories: subtitles, chapters, and
//! covers through the Asset Resolver, fonts directories through the Release Preparer.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::domain::{
    ancestor_dirs, detect_sub_lang, is_dialogue_track, lang_label, lang_mkv_tag, natural_sort_key,
    parse_episode, score_subtitle_category, season_is_exact, seasons_match,
    select_best_subtitle_track, EpisodeInfo, MkvTrack, NaturalSortToken, COVER_EXTENSIONS,
};
use crate::fonts::{find_fonts_dir, scan_fonts, FontInfo};
use crate::language::canonical;
use crate::scan::{
    create_parsed_file, list_subtitle_files, path_ext_lower, scan_assets, InspectedVideo,
    InspectionResult, ParsedFile, ScanCache,
};

fn ep_key(info: &EpisodeInfo) -> String {
    format!("{}|{}", info.ep_type, info.ep)
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

// ─── RELEASE PREPARATION ─────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct PreparedRelease {
    pub fonts_dir: PathBuf,
    pub resolver: AssetResolver,
}

/// Prepares the Release Directories of one batch: resolves each one's fonts directory and
/// indexes its assets while sharing directory and font scan caches across releases.
#[derive(Debug, Default)]
pub struct ReleasePreparer {
    scan_cache: ScanCache,
    fonts_dir_cache: HashMap<PathBuf, PathBuf>,
    font_cache: HashMap<PathBuf, FontInfo>,
}

impl ReleasePreparer {
    /// Resolves the fonts directory for `mkv_dir` and indexes the assets of every directory
    /// from `root_input_dir` down to it.
    pub fn prepare(
        &mut self,
        mkv_dir: &Path,
        root_input_dir: &Path,
        fonts_override: Option<&Path>,
        assets_dir: Option<&Path>,
    ) -> PreparedRelease {
        let search_dirs = ancestor_dirs(mkv_dir, root_input_dir);
        let fonts_dir = match fonts_override {
            Some(over) => over.to_path_buf(),
            None => {
                let mut fonts_dir_with_fonts = |dir: &Path| -> Option<PathBuf> {
                    let candidate = find_fonts_dir(dir, &mut self.fonts_dir_cache);
                    let scanned = scan_fonts(&candidate, &mut self.font_cache);
                    (scanned.count > 0).then_some(candidate)
                };
                search_dirs
                    .iter()
                    .rev()
                    .find_map(|d| fonts_dir_with_fonts(d))
                    .or_else(|| assets_dir.and_then(&mut fonts_dir_with_fonts))
                    .unwrap_or_else(|| mkv_dir.join("fonts"))
            }
        };
        let resolver = AssetResolver::discover(&search_dirs, assets_dir, &mut self.scan_cache);
        PreparedRelease {
            fonts_dir,
            resolver,
        }
    }

    /// The fonts found in `fonts_dir`, as the attachment arguments `mkvmerge` takes.
    pub fn fonts(&mut self, fonts_dir: &Path) -> FontInfo {
        scan_fonts(fonts_dir, &mut self.font_cache)
    }
}

// ─── SUBTITLE INDEX ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
struct SubEntry {
    file: ParsedFile,
    lang: String,
    is_ass: bool,
    is_dialogue: bool,
}

impl SubEntry {
    fn new(file: ParsedFile) -> Self {
        Self {
            lang: detect_sub_lang(&file.stem),
            is_ass: file
                .path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("ass")),
            is_dialogue: file.stem.split('.').any(is_dialogue_track),
            file,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubtitleSource {
    Same(PathBuf),
    Embedded(u32),
    Ancestor(PathBuf),
    Assets(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleMatch {
    pub source: SubtitleSource,
    pub language: String,
}

/// Best candidate from each automatic tier, in selection order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MatchedSubtitles {
    pub unnumbered: bool,
    pub candidates: Vec<SubtitleMatch>,
}

impl MatchedSubtitles {
    /// Embedded tracks on an unnumbered video are visible but ineligible for Remux.
    pub fn selected(&self) -> Option<&SubtitleMatch> {
        self.candidates.first().filter(|_| !self.unnumbered)
    }

    /// Whether an in-flight `--assets-dir` lookup could still change the automatic winner.
    pub fn awaits_assets(&self, preferred: Option<&str>) -> bool {
        if self.unnumbered {
            return false;
        }
        let preferred = preferred.and_then(canonical);
        let non_assets = self
            .candidates
            .iter()
            .find(|entry| !matches!(entry.source, SubtitleSource::Assets(_)));
        match (non_assets, preferred) {
            (None, _) => true,
            (Some(selected), Some(preferred)) => canonical(&selected.language) != Some(preferred),
            (Some(_), None) => false,
        }
    }
}

/// Releases without their own mirrored directory share the assets root's index.
pub type AssetsSubtitles = HashMap<String, Arc<SubIndex>>;

/// Mirror the release's relative path under the assets root when that folder exists.
pub(crate) fn release_assets_dir(assets: &Path, relative: &Path) -> PathBuf {
    if !relative.as_os_str().is_empty() && relative != Path::new(".") {
        let candidate = assets.join(relative);
        if candidate.is_dir() {
            return candidate;
        }
    }
    assets.to_owned()
}

fn fallback_dirs(assets: &Path) -> impl Iterator<Item = &Path> {
    std::iter::once(assets).chain(assets.parent().filter(|dir| dir.is_dir()))
}

/// Inspect only filenames in each release's assets folder and immediate parent.
pub async fn inspect_assets_subtitles(
    assets_dir: PathBuf,
    releases: Vec<String>,
) -> AssetsSubtitles {
    tokio::task::spawn_blocking(move || {
        if !assets_dir.is_dir() {
            return HashMap::new();
        }
        let mut files = HashMap::new();
        let mut indexes = HashMap::new();
        let mut result = HashMap::new();
        for release in releases {
            let dir = release_assets_dir(&assets_dir, Path::new(&release));
            let index = indexes.entry(dir).or_insert_with_key(|dir| {
                let mut index = SubIndex::new();
                for folder in fallback_dirs(dir) {
                    let entries = files.entry(folder.to_owned()).or_insert_with(|| {
                        list_subtitle_files(folder)
                            .into_iter()
                            .map(create_parsed_file)
                            .map(SubEntry::new)
                            .collect::<Vec<_>>()
                    });
                    for entry in entries.iter() {
                        index.add_entry(entry.clone());
                    }
                }
                Arc::new(index)
            });
            result.insert(release, Arc::clone(index));
        }
        result
    })
    .await
    .unwrap_or_default()
}

#[derive(Debug, Clone, Default)]
pub struct SubIndex {
    index: HashMap<String, Vec<SubEntry>>,
    index_paths: HashMap<String, HashSet<PathBuf>>,
    directories: Vec<PathBuf>,
    has_unparsed: bool,
}

impl SubIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Indexes root-relative POSIX subtitle candidate paths without touching the filesystem.
    pub fn from_candidates<I, S>(candidates: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut index = Self::new();
        for candidate in candidates {
            index.add(create_parsed_file(candidate.as_ref()));
        }
        // The manifest sorts full paths. Restore scan_assets' filename order for the
        // final tie-break within a directory, where all other priorities are equal.
        for entries in index.index.values_mut() {
            entries.sort_by_cached_key(|entry| natural_sort_key(&entry.file.name));
        }
        index
    }

    /// Preview automatic Remux from root-relative manifest paths and the assets lookup.
    pub fn match_episode(
        &self,
        video_name: &str,
        release: &str,
        tracks: &[MkvTrack],
        assets: Option<&SubIndex>,
        preferred: Option<&str>,
    ) -> MatchedSubtitles {
        let video = create_parsed_file(video_name);
        let dir = match release {
            "" => None,
            "." => Some(Path::new("")),
            path => Some(Path::new(path)),
        };
        self.matches(video.parsed.as_ref(), dir, tracks, assets, preferred)
    }

    fn matches(
        &self,
        parsed: Option<&EpisodeInfo>,
        dir: Option<&Path>,
        tracks: &[MkvTrack],
        assets: Option<&SubIndex>,
        preferred: Option<&str>,
    ) -> MatchedSubtitles {
        let preferred = preferred.and_then(canonical);
        let location = parsed.zip(dir);
        let same = location.and_then(|(episode, dir)| {
            self.lookup_ranked(episode, preferred, SubtitleSource::Same, |candidate| {
                (candidate == dir).then_some(0)
            })
        });
        let embedded = select_best_subtitle_track(tracks, None, preferred).map(|(id, language)| {
            SubtitleMatch {
                source: SubtitleSource::Embedded(id),
                language,
            }
        });
        let ancestor = location.and_then(|(episode, dir)| {
            self.lookup_ranked(episode, preferred, SubtitleSource::Ancestor, |candidate| {
                dir.ancestors()
                    .skip(1)
                    .position(|ancestor| ancestor == candidate)
            })
        });
        let fallback = parsed.zip(assets).and_then(|(episode, index)| {
            index.lookup_ranked(episode, preferred, SubtitleSource::Assets, |candidate| {
                index.directories.iter().position(|dir| dir == candidate)
            })
        });
        let mut candidates: Vec<_> = [same, embedded, ancestor, fallback]
            .into_iter()
            .flatten()
            .collect();
        if preferred.is_some() {
            // Stable so source order also decides ties and the Automatic fallback.
            candidates.sort_by_key(|entry| canonical(&entry.language) != preferred);
        }
        MatchedSubtitles {
            unnumbered: parsed.is_none(),
            candidates,
        }
    }

    pub fn add(&mut self, sub_file: ParsedFile) {
        self.add_entry(SubEntry::new(sub_file));
    }

    fn add_entry(&mut self, entry: SubEntry) {
        let sub_file = &entry.file;
        let Some(parsed) = &sub_file.parsed else {
            self.has_unparsed = true;
            return;
        };

        let key = ep_key(parsed);
        if !self
            .index_paths
            .entry(key.clone())
            .or_default()
            .insert(sub_file.path.clone())
        {
            return;
        }
        if let Some(dir) = sub_file.path.parent() {
            if !self.directories.iter().any(|existing| existing == dir) {
                self.directories.push(dir.to_path_buf());
            }
        }
        self.index.entry(key).or_default().push(entry);
    }

    fn lookup_ranked(
        &self,
        parsed: &EpisodeInfo,
        preferred: Option<&str>,
        source: fn(PathBuf) -> SubtitleSource,
        rank: impl Fn(&Path) -> Option<usize>,
    ) -> Option<SubtitleMatch> {
        let entries = self.index.get(&ep_key(parsed))?;
        entries
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| {
                let file_parsed = entry.file.parsed.as_ref()?;
                if !seasons_match(&parsed.season, &file_parsed.season) {
                    return None;
                }
                let distance = rank(entry.file.path.parent()?)?;
                let matching = preferred.filter(|&code| canonical(&entry.lang) == Some(code));
                Some((
                    (
                        matching.is_some(),
                        std::cmp::Reverse(distance),
                        season_is_exact(&parsed.season, &file_parsed.season),
                        score_subtitle_category(matching.unwrap_or(&entry.lang), entry.is_ass),
                        entry.is_dialogue,
                        std::cmp::Reverse(entry.file.name.len()),
                        std::cmp::Reverse(idx),
                    ),
                    entry,
                ))
            })
            .max_by_key(|(priority, _)| *priority)
            .map(|(_, best)| SubtitleMatch {
                source: source(best.file.path.clone()),
                language: best.lang.clone(),
            })
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty() && !self.has_unparsed
    }
}

// ─── CHAPTER INDEX ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct ChapterIndex {
    index: HashMap<String, Vec<(PathBuf, String)>>,
    unmatched: Vec<PathBuf>,
}

impl ChapterIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, xml_file: &ParsedFile) {
        if let Some(parsed) = &xml_file.parsed {
            self.index
                .entry(ep_key(parsed))
                .or_default()
                .push((xml_file.path.clone(), parsed.season.clone()));
        } else {
            self.unmatched.push(xml_file.path.clone());
        }
    }

    pub fn lookup(&self, parsed: &EpisodeInfo) -> Option<PathBuf> {
        self.lookup_with_warning(parsed).map(|(path, _)| path)
    }

    /// The chapter file for `parsed` and any warning for compatible sibling chapter files ignored.
    fn lookup_with_warning(&self, parsed: &EpisodeInfo) -> Option<(PathBuf, Option<String>)> {
        let entries = self.index.get(&ep_key(parsed))?;
        let compatible = entries
            .iter()
            .filter(|(_, season)| seasons_match(&parsed.season, season));
        let dir = compatible.clone().next()?.0.parent();
        let beside: Vec<&(PathBuf, String)> = compatible
            .filter(|(path, _)| path.parent() == dir)
            .collect();
        let chosen = beside
            .iter()
            .find(|(_, season)| season_is_exact(&parsed.season, season))
            .unwrap_or(&beside[0]);
        let ignored: Vec<String> = beside
            .iter()
            .filter(|candidate| candidate.0 != chosen.0)
            .map(|(path, _)| format!("'{}'", file_name_of(path)))
            .collect();
        let warning = (!ignored.is_empty()).then(|| {
            format!(
                "More than one chapter file for this episode in '{}': using '{}', ignoring {}",
                dir.unwrap_or(Path::new("")).display(),
                file_name_of(&chosen.0),
                ignored.join(", ")
            )
        });
        Some((chosen.0.clone(), warning))
    }

    /// Chapter files whose names carry no episode number, in index order.
    pub fn unmatched(&self) -> impl Iterator<Item = &Path> {
        self.unmatched.iter().map(PathBuf::as_path)
    }

    /// The single episode-less chapter file directly in `dir`, if there is exactly one.
    pub fn sole_unmatched_in(&self, dir: &Path) -> Option<&Path> {
        let mut own = self.unmatched().filter(|path| path.parent() == Some(dir));
        match (own.next(), own.next()) {
            (Some(sole), None) => Some(sole),
            _ => None,
        }
    }
}

// ─── COVER INDEX ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CoverKind {
    Underscore,
    Dot,
    Adjacent,
    Cover,
    Folder,
}

#[derive(Debug, Clone)]
struct CoverEntry {
    file: ParsedFile,
    episode: Option<EpisodeInfo>,
    kind: CoverKind,
    natural_name: Vec<NaturalSortToken>,
}

#[derive(Debug, Clone, Default)]
pub struct CoverIndex {
    entries: Vec<CoverEntry>,
    paths: HashSet<PathBuf>,
    directories: Vec<PathBuf>,
}

impl CoverIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, image_file: ParsedFile) {
        let ext = path_ext_lower(&image_file.path);
        if !COVER_EXTENSIONS.contains(&ext.as_str()) || !self.paths.insert(image_file.path.clone())
        {
            return;
        }

        let stem = image_file.stem.to_lowercase();
        let (kind, episode) = if stem == "cover" {
            (CoverKind::Cover, None)
        } else if stem == "folder" {
            (CoverKind::Folder, None)
        } else if stem.ends_with("_cover") || stem.ends_with(".cover") {
            let episode_stem = &image_file.stem[..image_file.stem.len() - "_cover".len()];
            let episode = parse_episode(episode_stem);
            let kind = if episode.is_some() {
                if stem.ends_with("_cover") {
                    CoverKind::Underscore
                } else {
                    CoverKind::Dot
                }
            } else {
                CoverKind::Adjacent
            };
            (kind, episode)
        } else {
            (CoverKind::Adjacent, None)
        };

        if let Some(dir) = image_file.path.parent() {
            if !self.directories.iter().any(|existing| existing == dir) {
                self.directories.push(dir.to_path_buf());
            }
        }
        self.entries.push(CoverEntry {
            natural_name: natural_sort_key(&image_file.name),
            file: image_file,
            episode,
            kind,
        });
    }

    fn best_match(
        &self,
        video: &ParsedFile,
        dir_rank: impl Fn(&Path) -> Option<usize>,
    ) -> Option<PathBuf> {
        let video_parent = video.path.parent();
        self.entries
            .iter()
            .filter_map(|entry| {
                let entry_dir = entry.file.path.parent()?;
                let distance = match entry.kind {
                    CoverKind::Adjacent => {
                        if video_parent != Some(entry_dir) || entry.file.stem != video.stem {
                            return None;
                        }
                        dir_rank(entry_dir)?
                    }
                    _ => dir_rank(entry_dir)?,
                };
                let open = match entry.kind {
                    CoverKind::Underscore | CoverKind::Dot => {
                        let (target, candidate) =
                            video.parsed.as_ref().zip(entry.episode.as_ref())?;
                        if target.ep_type != candidate.ep_type
                            || target.ep != candidate.ep
                            || !seasons_match(&target.season, &candidate.season)
                        {
                            return None;
                        }
                        !season_is_exact(&target.season, &candidate.season)
                    }
                    _ => true,
                };
                Some(((distance, open), entry))
            })
            .min_by(|(a_rank, a), (b_rank, b)| {
                a_rank
                    .cmp(b_rank)
                    .then_with(|| a.kind.cmp(&b.kind))
                    .then_with(|| a.natural_name.cmp(&b.natural_name))
                    .then_with(|| a.file.path.cmp(&b.file.path))
            })
            .map(|(_, entry)| entry.file.path.clone())
    }

    pub fn lookup(&self, video: &ParsedFile) -> Option<PathBuf> {
        let parent = video.path.parent()?;
        self.best_match(video, |dir| {
            parent.ancestors().position(|ancestor| ancestor == dir)
        })
    }

    fn lookup_fallback(&self, video: &ParsedFile) -> Option<PathBuf> {
        self.best_match(video, |dir| self.directories.iter().position(|d| d == dir))
    }
}

// ─── ASSET RESOLVER ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAssets {
    pub subtitle_file: Option<PathBuf>,
    pub embedded_sub_id: Option<u32>,
    pub subtitle_lang: String,
    pub subtitle_label: String,
    pub subtitle_mkv_lang: String,
    pub matched_subtitle: bool,
    pub chapter_file: Option<PathBuf>,
    pub chapter_warning: Option<String>,
    pub cover_file: Option<PathBuf>,
    pub skip_reason: Option<String>,
}

#[derive(Debug, Clone)]
struct SubResolution {
    subtitle_file: Option<PathBuf>,
    embedded_sub_id: Option<u32>,
    lang: String,
    matched: bool,
    skip_reason: Option<String>,
}

impl SubResolution {
    fn from_assigned(assigned: &Path) -> Self {
        let stem = assigned
            .file_stem()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        Self::external(assigned.to_path_buf(), detect_sub_lang(&stem))
    }

    fn external(path: PathBuf, lang: String) -> Self {
        Self {
            subtitle_file: Some(path),
            embedded_sub_id: None,
            lang,
            matched: true,
            skip_reason: None,
        }
    }

    fn embedded(track_id: u32, lang: String) -> Self {
        Self {
            subtitle_file: None,
            embedded_sub_id: Some(track_id),
            lang,
            matched: true,
            skip_reason: None,
        }
    }

    fn unmatched(reason: impl Into<String>) -> Self {
        Self {
            subtitle_file: None,
            embedded_sub_id: None,
            lang: "und".to_string(),
            matched: false,
            skip_reason: Some(reason.into()),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AssetResolver {
    pub sub_index: SubIndex,
    pub chap_index: ChapterIndex,
    pub cover_index: CoverIndex,
    pub fallback_sub_index: Option<SubIndex>,
    pub fallback_chap_index: Option<ChapterIndex>,
    pub fallback_cover_index: Option<CoverIndex>,
}

impl AssetResolver {
    pub fn has_subtitles(&self) -> bool {
        !self.sub_index.is_empty()
            || self
                .fallback_sub_index
                .as_ref()
                .is_some_and(|fb| !fb.is_empty())
    }

    /// Indexes the assets of `search_dirs` (root first, indexed deepest first) and, when given,
    /// of `assets_dir` and its parent as the fallback indices.
    pub fn discover(
        search_dirs: &[PathBuf],
        assets_dir: Option<&Path>,
        scan_cache: &mut ScanCache,
    ) -> Self {
        let mut sub_index = SubIndex::new();
        let mut chap_index = ChapterIndex::new();
        let mut cover_index = CoverIndex::new();

        for d in search_dirs.iter().rev() {
            let assets = scan_assets(d, Some(scan_cache));
            for sub in &assets.subs {
                sub_index.add(sub.clone());
            }
            for chap in &assets.chapters {
                chap_index.add(chap);
            }
            for cov in &assets.covers {
                cover_index.add(cov.clone());
            }
        }

        let mut fallback_sub_index = None;
        let mut fallback_chap_index = None;
        let mut fallback_cover_index = None;

        if let Some(assets) = assets_dir {
            // Subtitles follow the preview's directory check. Covers and chapters can
            // still fall back to the parent when a season directory is missing.
            fallback_sub_index = assets.is_dir().then(SubIndex::new);
            let mut fb_chap = ChapterIndex::new();
            let mut fb_cov = CoverIndex::new();

            for fb_dir in fallback_dirs(assets) {
                let found = scan_assets(fb_dir, Some(scan_cache));
                if let Some(index) = &mut fallback_sub_index {
                    for sub in &found.subs {
                        index.add(sub.clone());
                    }
                }
                for chap in &found.chapters {
                    fb_chap.add(chap);
                }
                for cov in &found.covers {
                    fb_cov.add(cov.clone());
                }
            }

            fallback_chap_index = Some(fb_chap);
            fallback_cover_index = Some(fb_cov);
        }

        Self {
            sub_index,
            chap_index,
            cover_index,
            fallback_sub_index,
            fallback_chap_index,
            fallback_cover_index,
        }
    }

    fn resolve_sub(
        &self,
        video: &ParsedFile,
        parsed: &EpisodeInfo,
        inspected: Option<&InspectedVideo>,
        assigned_subtitle: Option<&Path>,
        preferred: Option<&str>,
    ) -> SubResolution {
        if let Some(assigned) = assigned_subtitle {
            return SubResolution::from_assigned(assigned);
        }

        let matches = self.sub_index.matches(
            Some(parsed),
            video.path.parent(),
            inspected.map_or(&[], InspectedVideo::tracks),
            self.fallback_sub_index.as_ref(),
            preferred,
        );
        if let Some(SubtitleMatch { source, language }) = matches.candidates.into_iter().next() {
            return match source {
                SubtitleSource::Embedded(id) => SubResolution::embedded(id, language),
                SubtitleSource::Same(path)
                | SubtitleSource::Ancestor(path)
                | SubtitleSource::Assets(path) => SubResolution::external(path, language),
            };
        }

        let skip_reason = if self.has_subtitles() {
            "subtitle files found but none matched"
        } else {
            "no subtitle files found"
        };
        SubResolution::unmatched(skip_reason)
    }

    /// Release-tree cover for `video`; the assets-directory fallback applies only when the
    /// source carries no cover of its own.
    pub fn resolve_cov(&self, video: &ParsedFile, has_source_cover: bool) -> Option<PathBuf> {
        if let Some(cov) = self.cover_index.lookup(video) {
            return Some(cov);
        }
        if !has_source_cover {
            return self
                .fallback_cover_index
                .as_ref()
                .and_then(|fb| fb.lookup_fallback(video));
        }
        None
    }

    fn resolve_chap(
        &self,
        parsed: &EpisodeInfo,
        has_source_chapters: bool,
        claimed_chapter: Option<&Path>,
    ) -> Option<(PathBuf, Option<String>)> {
        if let Some(chap) = self.chap_index.lookup_with_warning(parsed) {
            return Some(chap);
        }
        if !has_source_chapters {
            if let Some(claimed) = claimed_chapter {
                return Some((claimed.to_path_buf(), None));
            }
            if let Some(fb_chap) = &self.fallback_chap_index {
                return fb_chap.lookup_with_warning(parsed);
            }
        }
        None
    }

    /// Resolves the assets of `video`.
    pub fn resolve_for(
        &self,
        video: &ParsedFile,
        inspected: Option<&InspectedVideo>,
        claimed_chapter: Option<&Path>,
        assigned_subtitle: Option<&Path>,
        preferred: Option<&str>,
    ) -> ResolvedAssets {
        let has_source_chapters = inspected.is_some_and(|i| i.has_chapters());
        let has_source_cover = inspected.is_some_and(|i| i.cover_attachment().is_some());

        let (sub_res, chapter) = if let Some(parsed) = &video.parsed {
            let sub = self.resolve_sub(video, parsed, inspected, assigned_subtitle, preferred);
            let chap = self.resolve_chap(parsed, has_source_chapters, claimed_chapter);
            (sub, chap)
        } else {
            let sub = match assigned_subtitle {
                Some(assigned) => SubResolution::from_assigned(assigned),
                None => SubResolution::unmatched("unnumbered video"),
            };
            (sub, None)
        };
        let (chapter_file, chapter_warning) = match chapter {
            Some((file, warning)) => (Some(file), warning),
            None => (None, None),
        };
        let cover_file = self.resolve_cov(video, has_source_cover);

        let subtitle_label = lang_label(&sub_res.lang).to_string();
        let subtitle_mkv_lang = lang_mkv_tag(&sub_res.lang).to_string();

        ResolvedAssets {
            subtitle_file: sub_res.subtitle_file,
            embedded_sub_id: sub_res.embedded_sub_id,
            subtitle_lang: sub_res.lang,
            subtitle_label,
            subtitle_mkv_lang,
            matched_subtitle: sub_res.matched,
            chapter_file,
            chapter_warning,
            cover_file,
            skip_reason: sub_res.skip_reason,
        }
    }
}

/// Assigns the Release Directory's only episode-less chapter file to its only episode that has
/// neither a matching chapter file nor embedded chapters. Any ambiguity leaves it unclaimed.
pub fn claim_leftover_chapters(
    videos: &[ParsedFile],
    inspection_results: &HashMap<PathBuf, InspectionResult>,
    resolver: &AssetResolver,
) -> HashMap<PathBuf, PathBuf> {
    let Some(sole_chapter) = videos
        .first()
        .and_then(|video| video.path.parent())
        .and_then(|dir| resolver.chap_index.sole_unmatched_in(dir))
    else {
        return HashMap::new();
    };

    let mut candidates = videos.iter().filter(|video| {
        let Some(parsed) = &video.parsed else {
            return false;
        };
        resolver.chap_index.lookup(parsed).is_none()
            && !inspection_results
                .get(&video.path)
                .and_then(|r| r.as_ref().ok())
                .is_some_and(|v| v.has_chapters())
    });

    match (candidates.next(), candidates.next()) {
        (Some(video), None) => HashMap::from([(video.path.clone(), sole_chapter.to_path_buf())]),
        _ => HashMap::new(),
    }
}
