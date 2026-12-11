/// Returns the available CPU parallelism for sizing defaults.
pub(crate) fn cpu_count() -> usize {
    std::thread::available_parallelism()
        .map(|p| p.get())
        .unwrap_or(4)
}

/// Derives the per-job FFmpeg `-threads` value from core count and active batch workers.
///
/// `-threads` precedes `-i`, capping the FLAC decoder's threads (libopus is single-threaded).
pub(crate) fn transcode_governor_threads(cores: usize, workers: usize) -> usize {
    (cores / workers.max(1)).clamp(1, 4)
}

/// The default batch worker count for `cores`, clamped to [1, 16].
pub(crate) fn default_workers_for(cores: usize) -> usize {
    cores.clamp(1, 16)
}

/// [`default_workers_for`] applied to this machine's core count.
pub(crate) fn default_workers() -> usize {
    default_workers_for(cpu_count())
}

/// Derives preflight or execution probe semaphore concurrency from active/default workers.
pub(crate) fn probe_concurrency(workers: usize) -> usize {
    (workers * 2).clamp(2, 16)
}
