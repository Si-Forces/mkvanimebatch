//! Directory Inspection port: canonicalizes a path and runs `mkv-core`'s inspection manifest
//! under the shared `ScanState` and session `InspectCacheState`.

use crate::control::{InspectCacheState, ScanState};
use crate::job::DirectoryIdentity;
use mkv_core::assets::AssetsSubtitles;
use mkv_core::manifest::InspectionManifest;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

pub trait Inspector: Send + Sync + 'static {
    /// Inspects `path` under inspection ID `id` and returns `(manifest, canonical_identity)`.
    /// Called inline on the actor to schedule `id` in `ScanState`; the returned future runs off
    /// the actor.
    fn inspect(
        &self,
        id: u64,
        path: String,
        no_cache: bool,
    ) -> impl Future<Output = Result<(InspectionManifest, DirectoryIdentity), String>> + Send + use<Self>;

    /// Independent of ScanState so changing the assets folder cannot cancel a video scan.
    fn inspect_assets_subtitles(
        &self,
        assets_dir: PathBuf,
        releases: Vec<String>,
    ) -> impl Future<Output = AssetsSubtitles> + Send;

    fn clear_cache(&self) -> impl Future<Output = Result<(), String>> + Send;
}

pub async fn canonicalize_directory(path: String) -> Result<(PathBuf, DirectoryIdentity), String> {
    let dir = tokio::task::spawn_blocking(move || std::fs::canonicalize(path))
        .await
        .map_err(|e| format!("Async runtime error: {e}"))?
        .map_err(|e| format!("Invalid directory path: {e}"))?;
    let identity = DirectoryIdentity::from_canonical_path(&dir);
    Ok((dir, identity))
}

pub struct EngineInspector {
    pub scan: Arc<ScanState>,
    pub cache: InspectCacheState,
}

impl Inspector for EngineInspector {
    fn inspect(
        &self,
        id: u64,
        path: String,
        no_cache: bool,
    ) -> impl Future<Output = Result<(InspectionManifest, DirectoryIdentity), String>> + Send + use<>
    {
        let (scan, cache) = (Arc::clone(&self.scan), self.cache.clone());
        let inspection = scan.schedule(id);
        async move {
            let result = async {
                scan.ensure_accepting_starts()?;
                let (dir, identity) = canonicalize_directory(path).await?;
                let cancel_token = inspection.begin(&dir)?;
                let cache = if no_cache {
                    None
                } else {
                    Some(cache.shared().await?)
                };
                let manifest = mkv_core::manifest::generate_inspection_manifest(
                    &dir,
                    cache,
                    Some(&cancel_token),
                )
                .await?;
                Ok((manifest, identity))
            }
            .await;
            result.map_err(|error| inspection.explain(error))
        }
    }

    async fn inspect_assets_subtitles(
        &self,
        assets_dir: PathBuf,
        releases: Vec<String>,
    ) -> AssetsSubtitles {
        mkv_core::assets::inspect_assets_subtitles(assets_dir, releases).await
    }

    async fn clear_cache(&self) -> Result<(), String> {
        self.cache.clear().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::INSPECTION_SUPERSEDED;

    fn block_on<F: Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    fn engine() -> EngineInspector {
        EngineInspector {
            scan: Arc::default(),
            cache: InspectCacheState::default(),
        }
    }

    #[test]
    fn test_engine_inspector_returns_canonical_identity_and_clears_active_state() {
        let tmp = tempfile::tempdir().unwrap();
        let spelled = tmp.path().join(".").to_string_lossy().into_owned();
        let inspector = engine();

        let (manifest, identity) = block_on(inspector.inspect(1, spelled, true)).unwrap();
        assert!(manifest.items.is_empty());
        assert_eq!(
            std::fs::canonicalize(identity.as_str()).unwrap(),
            std::fs::canonicalize(tmp.path()).unwrap()
        );
        assert!(!inspector.scan.is_active());
    }

    #[test]
    fn test_superseded_and_missing_inspections_report_expected_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let inspector = engine();

        let newer = inspector.scan.schedule(2);
        let _token = newer.begin(tmp.path()).unwrap();
        let older = block_on(inspector.inspect(1, tmp.path().to_string_lossy().into_owned(), true));
        assert_eq!(older.unwrap_err(), INSPECTION_SUPERSEDED);
        drop(newer);

        let missing = tmp.path().join("missing").to_string_lossy().into_owned();
        let err = block_on(inspector.inspect(3, missing, true)).unwrap_err();
        assert!(err.starts_with("Invalid directory path: "), "{err}");
    }
}
