//! Telemetry sampling cadence (1 s busy / 30 s idle, paused while hidden) and elapsed-clock
//! refresh piggybacked on the 1 s busy tick.

use super::{Core, Msg, Publisher};
use crate::control::Launcher;
use crate::inspection::Inspector;
use crate::telemetry::{Sampler, TelemetryData, TelemetryView};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

pub(super) const BUSY_PERIOD: Duration = Duration::from_secs(1);
pub(super) const IDLE_PERIOD: Duration = Duration::from_secs(30);

pub(super) struct Telemetry {
    visible: bool,
    sampling: bool,
    pub(super) poll_at: Option<Instant>,
    busy: bool,
    pub(super) view: Option<TelemetryView>,
}

impl Default for Telemetry {
    fn default() -> Self {
        Self {
            visible: true,
            sampling: false,
            poll_at: None,
            busy: false,
            view: None,
        }
    }
}

impl<P: Publisher, I: Inspector, L: Launcher, S: Sampler> Core<P, I, L, S> {
    pub(super) fn restart_telemetry(&mut self) {
        if !self.telemetry.visible {
            self.telemetry.poll_at = None;
            return;
        }
        let period = if self.telemetry.busy {
            BUSY_PERIOD
        } else {
            IDLE_PERIOD
        };
        self.telemetry.poll_at = Some(Instant::now() + period);
        self.sample();
    }

    pub(super) fn poll_if_due(&mut self) {
        let now = Instant::now();
        let Some(at) = self.telemetry.poll_at.filter(|&at| at <= now) else {
            return;
        };
        let period = if self.telemetry.busy {
            BUSY_PERIOD
        } else {
            IDLE_PERIOD
        };
        let next = at + period;
        self.telemetry.poll_at = Some(if next <= now { now + period } else { next });
        // Refresh processing elapsed times and batch clock on the 1 s busy tick.
        if self.active {
            self.touch_job();
        }
        self.sample();
    }

    pub(super) fn follow_busy(&mut self) {
        let busy = self.busy();
        if busy != self.telemetry.busy {
            self.telemetry.busy = busy;
            self.restart_telemetry();
        }
    }

    pub(super) fn view_visible(&mut self, visible: bool) -> bool {
        if visible == self.telemetry.visible {
            return false;
        }
        self.telemetry.visible = visible;
        self.restart_telemetry();
        if visible && self.active {
            self.touch_job();
        }
        true
    }

    fn sample(&mut self) {
        if self.telemetry.sampling {
            return;
        }
        self.telemetry.sampling = true;
        let sampler = Arc::clone(&self.sampler);
        self.spawn_msg(async move { sampler.sample().await }, Msg::Sampled);
    }

    pub(super) fn sampled(&mut self, result: Result<TelemetryData, String>) {
        self.telemetry.sampling = false;
        if let Ok(data) = result {
            self.telemetry.view.get_or_insert_default().push(&data);
            self.dirty = true;
        }
    }
}
