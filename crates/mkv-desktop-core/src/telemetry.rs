//! System telemetry: CPU, memory, and write rate of the app and its direct Media Tool children.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Mutex};
use sysinfo::{
    CpuRefreshKind, MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind,
    System,
};

pub struct TelemetryState {
    inner: Mutex<TelemetryInner>,
}

struct TelemetryInner {
    sys: System,
    last_poll: Option<std::time::Instant>,
}

impl Default for TelemetryState {
    fn default() -> Self {
        Self {
            inner: Mutex::new(TelemetryInner {
                sys: System::new_with_specifics(
                    RefreshKind::nothing()
                        .with_cpu(CpuRefreshKind::everything())
                        .with_memory(MemoryRefreshKind::everything()),
                ),
                last_poll: None,
            }),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TelemetryData {
    pub cpu_pct: f32,
    pub ram_used_mb: u64,
    pub ram_total_mb: u64,
    pub ram_pct: f32,
    pub io_mb_s: f32,
}

const KNOWN_ENGINE_PREFIXES: [&str; 3] = ["mkvmerge", "mkvextract", "ffmpeg"];

#[inline]
fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// Whether `pid` is this process or a direct child Media Tool.
fn is_engine_process(
    pid: Pid,
    process_name: &str,
    parent_fn: impl Fn(Pid) -> Option<Pid>,
    self_pid: Pid,
) -> bool {
    if pid == self_pid {
        return true;
    }
    KNOWN_ENGINE_PREFIXES
        .iter()
        .any(|prefix| starts_with_ignore_ascii_case(process_name, prefix))
        && parent_fn(pid) == Some(self_pid)
}

impl TelemetryState {
    /// Polls this process and its Media Tools. Call off the UI thread.
    pub fn sample(&self) -> Result<TelemetryData, String> {
        let mut guard = self.inner.lock().map_err(|e| e.to_string())?;
        Ok(poll(&mut guard, Pid::from_u32(std::process::id())))
    }
}

pub trait Sampler: Send + Sync + 'static {
    fn sample(&self) -> impl Future<Output = Result<TelemetryData, String>> + Send;
}

#[derive(Clone, Default)]
pub struct EngineSampler(pub Arc<TelemetryState>);

impl Sampler for EngineSampler {
    async fn sample(&self) -> Result<TelemetryData, String> {
        let state = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || state.sample())
            .await
            .map_err(|e| format!("Async runtime error: {e}"))?
    }
}

/// How many samples of each series a sparkline keeps.
pub const SPARK_SAMPLES: usize = 40;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TelemetryView {
    pub cpu: String,
    pub ram: String,
    pub disk: String,
    pub samples: TelemetrySamples,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TelemetrySamples {
    pub cpu: VecDeque<f32>,
    pub ram: VecDeque<f32>,
    pub disk: VecDeque<f32>,
}

impl TelemetryView {
    pub fn push(&mut self, data: &TelemetryData) {
        let cpu = data.cpu_pct.max(0.0);
        let io = data.io_mb_s.max(0.0);
        let ram = data.ram_pct.max(0.0);
        for (series, value) in [
            (&mut self.samples.cpu, cpu),
            (&mut self.samples.ram, ram),
            (&mut self.samples.disk, io),
        ] {
            series.push_back(value);
            if series.len() > SPARK_SAMPLES {
                series.pop_front();
            }
        }
        self.cpu = format!("{:.0}%", cpu.round());
        self.ram = format!("{:.2} GB", data.ram_used_mb as f64 / 1024.0);
        self.disk = if io > 0.0 {
            format!("{io:.1} MB/s")
        } else {
            "Idle".to_string()
        };
    }
}

fn poll(inner: &mut TelemetryInner, self_pid: Pid) -> TelemetryData {
    let TelemetryInner { sys, last_poll } = inner;

    sys.refresh_cpu_all();
    sys.refresh_memory();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_disk_usage(),
    );

    let mut written_window = 0u64;
    for (pid, process) in sys.processes() {
        if is_engine_process(
            *pid,
            &process.name().to_string_lossy(),
            |p| sys.process(p).and_then(|proc| proc.parent()),
            self_pid,
        ) {
            written_window += process.disk_usage().written_bytes;
        }
    }
    let cpus = sys.cpus();
    let cpu_pct = if !cpus.is_empty() {
        let total: f32 = cpus.iter().map(|c| c.cpu_usage()).sum();
        (total / cpus.len() as f32).round()
    } else {
        sys.global_cpu_usage().round()
    };

    let ram_used = sys.used_memory() / 1024 / 1024;
    let ram_total = sys.total_memory() / 1024 / 1024;
    let ram_pct = if ram_total > 0 {
        ((ram_used as f32 / ram_total as f32) * 100.0).round()
    } else {
        0.0
    };
    let io_mb_s = match last_poll {
        Some(prev) => {
            let elapsed = prev.elapsed().as_secs_f64();
            if elapsed > 0.0 {
                (written_window as f64 / elapsed / (1024.0 * 1024.0)) as f32
            } else {
                0.0
            }
        }
        None => 0.0,
    };
    *last_poll = Some(std::time::Instant::now());

    TelemetryData {
        cpu_pct,
        ram_used_mb: ram_used,
        ram_total_mb: ram_total,
        ram_pct,
        io_mb_s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn data(cpu_pct: f32, ram_used_mb: u64, ram_pct: f32, io_mb_s: f32) -> TelemetryData {
        TelemetryData {
            cpu_pct,
            ram_used_mb,
            ram_total_mb: 16_384,
            ram_pct,
            io_mb_s,
        }
    }

    #[test]
    fn test_telemetry_view_formats_and_caps_samples() {
        let mut view = TelemetryView::default();
        view.push(&data(37.0, 5243, 32.0, 3.44));
        assert_eq!(
            (view.cpu.as_str(), view.ram.as_str(), view.disk.as_str()),
            ("37%", "5.12 GB", "3.4 MB/s")
        );
        view.push(&data(0.0, 0, 0.0, 0.0));
        assert_eq!(
            (view.cpu.as_str(), view.ram.as_str(), view.disk.as_str()),
            ("0%", "0.00 GB", "Idle")
        );

        for step in 0..SPARK_SAMPLES {
            view.push(&data(step as f32, 0, 0.0, 0.0));
        }
        assert_eq!(view.samples.cpu.len(), SPARK_SAMPLES);
        assert_eq!(view.samples.cpu.front(), Some(&0.0));
        assert_eq!(view.samples.cpu.back(), Some(&((SPARK_SAMPLES - 1) as f32)));
    }

    #[test]
    fn test_is_engine_process_ancestry_and_naming() {
        let self_pid = Pid::from_u32(100);
        let child_pid = Pid::from_u32(101);
        let grandchild_pid = Pid::from_u32(102);
        let unrelated_process = Pid::from_u32(201);
        let unrelated_app = Pid::from_u32(300);

        let parents = HashMap::from([
            (child_pid, self_pid),
            (grandchild_pid, child_pid),
            (unrelated_process, Pid::from_u32(999)),
            (unrelated_app, self_pid),
        ]);
        let parent_fn = |p| parents.get(&p).copied();

        assert!(is_engine_process(
            self_pid,
            "mkvanimebatch",
            parent_fn,
            self_pid
        ));
        assert!(is_engine_process(
            child_pid, "mkvmerge", parent_fn, self_pid
        ));
        assert!(is_engine_process(
            child_pid,
            "mkvextract",
            parent_fn,
            self_pid
        ));
        assert!(is_engine_process(child_pid, "ffmpeg", parent_fn, self_pid));
        assert!(!is_engine_process(
            grandchild_pid,
            "mkvmerge",
            parent_fn,
            self_pid
        ));
        assert!(!is_engine_process(
            unrelated_process,
            "mkvmerge",
            parent_fn,
            self_pid
        ));
        assert!(!is_engine_process(
            unrelated_app,
            "chrome",
            parent_fn,
            self_pid
        ));
        assert!(!is_engine_process(
            child_pid,
            "アニメプロセス",
            parent_fn,
            self_pid
        ));
    }
}
