//! Maps Desktop Core telemetry samples into 64x20 sparkline SVG paths for the bottom bar.

use mkv_anime_batch_ui::{App, Telemetry};
use mkv_desktop_core::telemetry::TelemetryView;
use std::fmt::Write;

const SPARK_WIDTH: f32 = 64.0;
const SPARK_HEIGHT: f32 = 20.0;
const DISK_FLOOR: f32 = 50.0;

fn spark_commands<'a>(samples: impl ExactSizeIterator<Item = &'a f32>, max: f32) -> String {
    let count = samples.len();
    if count < 2 {
        return String::new();
    }
    #[allow(clippy::cast_precision_loss)]
    let step = SPARK_WIDTH / (count - 1) as f32;
    let mut commands = String::with_capacity(count * 12);
    for (i, &value) in samples.enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let x = i as f32 * step;
        let share = (value / max).clamp(0.0, 1.0);
        let y = SPARK_HEIGHT - 2.0 - share * (SPARK_HEIGHT - 4.0);
        let verb = if i == 0 { 'M' } else { 'L' };
        let _ = write!(commands, "{verb}{x:.1} {y:.1} ");
    }
    commands.truncate(commands.trim_end().len());
    commands
}

pub(crate) fn map(view: &TelemetryView) -> Telemetry {
    let samples = &view.samples;
    let disk_max = samples.disk.iter().copied().fold(DISK_FLOOR, f32::max);
    Telemetry {
        cpu: view.cpu.as_str().into(),
        ram: view.ram.as_str().into(),
        disk: view.disk.as_str().into(),
        cpu_line: spark_commands(samples.cpu.iter(), 100.0).into(),
        ram_line: spark_commands(samples.ram.iter(), 100.0).into(),
        disk_line: spark_commands(samples.disk.iter(), disk_max).into(),
    }
}

pub(crate) fn show(app: &App, view: Option<&TelemetryView>) {
    if let Some(view) = view {
        app.set_telemetry(map(view));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn test_spark_commands_and_disk_scaling() {
        let samples = VecDeque::from([0.0, 50.0, 100.0]);
        assert_eq!(
            spark_commands(samples.iter(), 100.0),
            "M0.0 18.0 L32.0 10.0 L64.0 2.0"
        );
        assert_eq!(spark_commands(VecDeque::from([3.0]).iter(), 100.0), "");

        let mut view = TelemetryView {
            cpu: "37%".into(),
            ram: "5.12 GB".into(),
            disk: "25.0 MB/s".into(),
            ..TelemetryView::default()
        };
        view.samples.disk = VecDeque::from([5.0, 25.0]);
        assert_eq!(map(&view).disk_line, "M0.0 16.4 L64.0 10.0");
    }
}
