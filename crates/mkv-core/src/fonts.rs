//! Font discovery, deduplication, and transactional promotion.
//!
//! Lifecycle: claim -> stage -> deduplicate -> promote (or release).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use blake2::{Blake2b512, Digest};
use parking_lot::Mutex;

use crate::domain::{
    font_mime, natural_sort_key, promote_file, safe_filename, unique_file_token, FONT_EXTENSIONS,
};

pub(crate) const FONT_DIR_NAMES: &[&str] = &["fonts", "font", "attachments"];

/// The hex BLAKE2b-512 digest of a file, used for content-based deduplication.
pub fn hash_file(filepath: &Path) -> Result<String, std::io::Error> {
    let mut file = File::open(filepath)?;
    let mut hasher = Blake2b512::new();
    let mut buffer = [0u8; 65536];

    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }

    let result = hasher.finalize();
    Ok(format!("{result:x}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FontInfo {
    pub args: Vec<String>,
    pub count: usize,
}

/// Builds the mkvmerge attachment arguments for every font in `fonts_dir`, serving and filling
/// `font_cache`.
pub fn scan_fonts(fonts_dir: &Path, font_cache: &mut HashMap<PathBuf, FontInfo>) -> FontInfo {
    if let Some(info) = font_cache.get(fonts_dir) {
        return info.clone();
    }

    if !fonts_dir.is_dir() {
        return FontInfo::default();
    }
    let Ok(entries) = fs::read_dir(fonts_dir) else {
        return FontInfo::default();
    };

    let mut fonts: Vec<(PathBuf, String, &'static str)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let ext = path
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy()))
                .unwrap_or_default();
            let mime = font_mime(&ext)?;
            if !path.is_file() {
                return None;
            }
            let file_name = entry.file_name().to_string_lossy().into_owned();
            Some((path, file_name, mime))
        })
        .collect();
    fonts.sort_by_key(|(_, file_name, _)| natural_sort_key(file_name));

    let count = fonts.len();
    let mut args = Vec::with_capacity(count * 4);
    for (path, _, mime) in fonts {
        args.push("--attachment-mime-type".to_string());
        args.push(mime.to_string());
        args.push("--attach-file".to_string());
        args.push(path.to_string_lossy().into_owned());
    }

    let info = FontInfo { args, count };
    font_cache.insert(fonts_dir.to_path_buf(), info.clone());
    info
}

/// Resolves which directory to use for fonts under `input_dir`: `input_dir/fonts` if present,
/// else the first ASCII-case-insensitive match among `fonts`/`font`/`attachments`, else `input_dir/fonts`.
pub fn find_fonts_dir(
    input_dir: &Path,
    fonts_dir_cache: &mut HashMap<PathBuf, PathBuf>,
) -> PathBuf {
    if let Some(cached) = fonts_dir_cache.get(input_dir) {
        return cached.clone();
    }
    let resolved = locate_fonts_dir(input_dir);
    fonts_dir_cache.insert(input_dir.to_path_buf(), resolved.clone());
    resolved
}

fn locate_fonts_dir(input_dir: &Path) -> PathBuf {
    let exact = input_dir.join("fonts");
    if exact.is_dir() {
        return exact;
    }

    let Ok(entries) = fs::read_dir(input_dir) else {
        return exact;
    };
    entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            FONT_DIR_NAMES.iter().any(|d| name.eq_ignore_ascii_case(d))
        })
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .min()
        .unwrap_or(exact)
}

// ─── FONT CLAIM & REGISTRY ───────────────────────────────────────────────────

/// What `FontRegistry::promote` did with a staged font.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontPromotion {
    /// Saved at this path.
    Promoted(PathBuf),
    /// Its content is already saved, so the staged copy was dropped.
    Duplicate,
    /// Not saved; the reason reads after "was not saved:" in the Log Channel line.
    Failed(String),
}

/// A reservation of a sanitized font name and size, plus the staging path its bytes go to.
#[derive(Debug)]
pub struct FontClaim {
    pub staging_path: PathBuf,
    identity: (String, u64),
    promoted: bool,
    released: bool,
}

impl FontClaim {
    /// The sanitized file name the font is claimed under.
    pub fn name(&self) -> &str {
        &self.identity.0
    }
}

#[derive(Default)]
struct FontRegistryState {
    claimed_hashes: HashSet<String>,
    claimed_name_size: HashSet<(String, u64)>,
    /// Seeded font paths by file size, hashed lazily when a staged font of that size is promoted.
    unhashed_seeded: HashMap<u64, Vec<PathBuf>>,
}

/// Drops `claim`'s (name, size) reservation and its staging file.
fn release_locked(state: &mut FontRegistryState, claim: &mut FontClaim) {
    state.claimed_name_size.remove(&claim.identity);
    let _ = fs::remove_file(&claim.staging_path);
    claim.released = true;
}

pub struct FontRegistry {
    fonts_dir: PathBuf,
    staging_dir: PathBuf,
    state: Mutex<FontRegistryState>,
}

impl FontRegistry {
    pub fn new(fonts_dir: PathBuf) -> Self {
        let staging_dir = fonts_dir.join(".font_staging");
        let registry = Self {
            fonts_dir,
            staging_dir,
            state: Mutex::new(FontRegistryState::default()),
        };
        registry.seed_existing();
        registry
    }

    fn seed_existing(&self) {
        let Ok(entries) = fs::read_dir(&self.fonts_dir) else {
            return;
        };

        let mut state = self.state.lock();
        for entry in entries.flatten() {
            let path = entry.path();
            let is_font = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                FONT_EXTENSIONS
                    .iter()
                    .any(|f| f.strip_prefix('.').unwrap_or(f).eq_ignore_ascii_case(e))
            });
            if !is_font {
                continue;
            }
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let size = meta.len();
            let file_name = entry.file_name().to_string_lossy().into_owned();
            state.claimed_name_size.insert((file_name, size));
            state.unhashed_seeded.entry(size).or_default().push(path);
        }
    }

    /// The content hashes computed so far.
    pub fn claimed_hashes(&self) -> HashSet<String> {
        self.state.lock().claimed_hashes.clone()
    }

    /// Reserves a font by sanitized name and size, or returns `None` if already claimed.
    pub fn claim(&self, name: &str, size: u64) -> Option<FontClaim> {
        let identity = (safe_filename(name), size);
        let mut state = self.state.lock();
        if state.claimed_name_size.contains(&identity) {
            return None;
        }

        let _ = fs::create_dir_all(&self.staging_dir);
        state.claimed_name_size.insert(identity.clone());
        let staging_file = format!(".tmp_{}_{}", unique_file_token(), identity.0);

        Some(FontClaim {
            staging_path: self.staging_dir.join(staging_file),
            identity,
            promoted: false,
            released: false,
        })
    }

    /// Validates, hashes, deduplicates, and atomically promotes a staged font into `fonts_dir`.
    pub fn promote(&self, claim: &mut FontClaim) -> FontPromotion {
        let staged = match fs::metadata(&claim.staging_path) {
            Err(e) => Err(format!("could not read it: {e}")),
            Ok(meta) if !meta.is_file() => Err("it is not a regular file".to_string()),
            Ok(meta) if meta.len() == 0 => Err("the extracted file is empty".to_string()),
            Ok(meta) => hash_file(&claim.staging_path)
                .map(|hash| (hash, meta.len()))
                .map_err(|e| format!("could not read it: {e}")),
        };
        let (file_hash, size) = match staged {
            Ok(found) => found,
            Err(reason) => {
                let mut state = self.state.lock();
                release_locked(&mut state, claim);
                return FontPromotion::Failed(reason);
            }
        };

        let mut state = self.state.lock();
        if let Some(paths) = state.unhashed_seeded.remove(&size) {
            for path in paths {
                if let Ok(hash) = hash_file(&path) {
                    state.claimed_hashes.insert(hash);
                }
            }
        }

        if state.claimed_hashes.contains(&file_hash) {
            let _ = fs::remove_file(&claim.staging_path);
            claim.released = true;
            return FontPromotion::Duplicate;
        }

        if let Err(e) = fs::create_dir_all(&self.fonts_dir) {
            release_locked(&mut state, claim);
            return FontPromotion::Failed(format!(
                "could not create '{}': {e}",
                self.fonts_dir.display()
            ));
        }

        let target_path = self.vacant_target(claim.name(), &file_hash);
        if let Err(e) = promote_file(&claim.staging_path, &target_path) {
            release_locked(&mut state, claim);
            return FontPromotion::Failed(format!(
                "could not move it to '{}': {e}",
                target_path.display()
            ));
        }

        claim.promoted = true;
        state.claimed_hashes.insert(file_hash);
        FontPromotion::Promoted(target_path)
    }

    /// `fonts_dir/name`, or a sibling disambiguated by hash prefix and counter when taken.
    fn vacant_target(&self, name: &str, file_hash: &str) -> PathBuf {
        let target = self.fonts_dir.join(name);
        if !target.exists() {
            return target;
        }

        let stem = target
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ext = target
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let hash_prefix = file_hash.get(..8).unwrap_or(file_hash);

        let mut candidate = self.fonts_dir.join(format!("{stem}_{hash_prefix}{ext}"));
        let mut counter = 1;
        while candidate.exists() {
            candidate = self
                .fonts_dir
                .join(format!("{stem}_{hash_prefix}_{counter}{ext}"));
            counter += 1;
        }
        candidate
    }

    /// Releases a claim that is not yet promoted and deletes its staging file.
    pub fn release(&self, claim: &mut FontClaim) {
        if claim.promoted || claim.released {
            return;
        }
        release_locked(&mut self.state.lock(), claim);
    }

    /// Removes the staging directory if it is empty.
    pub fn cleanup_staging(&self) {
        let _ = fs::remove_dir(&self.staging_dir);
    }
}

/// RAII guard that releases every claim still held when it drops.
pub struct FontClaimsGuard<'a> {
    registry: &'a FontRegistry,
    claims: Vec<(u32, FontClaim)>,
}

impl<'a> FontClaimsGuard<'a> {
    pub fn new(registry: &'a FontRegistry) -> Self {
        Self {
            registry,
            claims: Vec::new(),
        }
    }

    pub fn push(&mut self, attachment_id: u32, claim: FontClaim) {
        self.claims.push((attachment_id, claim));
    }

    pub fn is_empty(&self) -> bool {
        self.claims.is_empty()
    }

    pub fn pop(&mut self) -> Option<(u32, FontClaim)> {
        self.claims.pop()
    }

    pub fn claims(&self) -> &[(u32, FontClaim)] {
        &self.claims
    }
}

impl Drop for FontClaimsGuard<'_> {
    fn drop(&mut self) {
        for (_, mut claim) in self.claims.drain(..) {
            self.registry.release(&mut claim);
        }
    }
}
