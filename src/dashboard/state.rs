use cfspeedtest::{
    run::{RunError, RunEvent, RunStatus, StopReason},
    speedtest::{Metadata, PayloadSize, TestType},
    SpeedTestCLIOptions,
};
use std::time::{Duration, Instant};

pub(super) enum Update {
    Run(RunEvent),
    Finished(Outcome),
}

pub(super) struct Outcome {
    pub status: RunStatus,
    pub stop: Option<StopReason>,
    pub exit: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Connecting,
    Latency,
    Transfer(usize),
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum View {
    Overview,
    Samples,
    Events,
}

impl View {
    pub const ALL: [Self; 3] = [Self::Overview, Self::Samples, Self::Events];

    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Samples => "Samples",
            Self::Events => "Events",
        }
    }
}

#[derive(Default)]
pub(super) struct Series {
    pub values: Vec<f64>,
    sorted: Vec<f64>,
}

impl Series {
    pub fn push(&mut self, value: f64) {
        if value.is_finite() && value >= 0.0 {
            self.values.push(value);
            let idx = self.sorted.partition_point(|v| *v <= value);
            self.sorted.insert(idx, value);
        }
    }

    pub fn max(&self) -> Option<f64> {
        self.sorted.last().copied()
    }

    pub fn mean(&self) -> Option<f64> {
        (!self.values.is_empty())
            .then(|| self.values.iter().sum::<f64>() / self.values.len() as f64)
    }

    // Nearest-rank p90, reported over all valid samples in the direction.
    pub fn p90(&self) -> Option<f64> {
        let rank = (9 * self.sorted.len()).div_ceil(10);
        rank.checked_sub(1).map(|index| self.sorted[index])
    }

    pub fn jitter(&self) -> Option<f64> {
        (self.values.len() > 1).then(|| {
            let sum = self
                .values
                .windows(2)
                .map(|v| (v[0] - v[1]).abs())
                .sum::<f64>();
            sum / (self.values.len() - 1) as f64
        })
    }

    // Interpolated quartiles for the distribution display.
    pub fn distribution(&self) -> Option<[f64; 5]> {
        let last = self.sorted.len().checked_sub(1)?;
        Some([0.0, 0.25, 0.5, 0.75, 1.0].map(|p| {
            let rank = p * last as f64;
            let low = rank.floor() as usize;
            let high = rank.ceil() as usize;
            self.sorted[low] + (self.sorted[high] - self.sorted[low]) * rank.fract()
        }))
    }
}

pub(super) struct Batch {
    pub direction: TestType,
    pub bytes: usize,
    pub target: u32,
    pub samples: Series,
    pub failures: u32,
    pub finished: bool,
}

pub(super) struct Dashboard {
    pub host: String,
    pub metadata: Option<Metadata>,
    pub latency: Series,
    pub latency_target: u32,
    pub latency_attempts: u32,
    pub download: Series,
    pub upload: Series,
    pub batches: Vec<Batch>,
    pub stage: Stage,
    pub errors: Vec<RunError>,
    pub retry_until: Option<Instant>,
    pub outcome: Option<Outcome>,
    pub started: Instant,
    pub finished: Option<Instant>,
    pub stopping: bool,
    pub view: View,
    pub offset: usize,
}

impl Dashboard {
    pub fn new(options: &SpeedTestCLIOptions, host: &str) -> Self {
        let sizes = PayloadSize::sizes_from_max(options.max_payload_size.clone());
        let batches = [
            (options.should_download(), TestType::Download),
            (options.should_upload(), TestType::Upload),
        ]
        .into_iter()
        .filter(|(enabled, _)| *enabled)
        .flat_map(|(_, direction)| {
            sizes.iter().map(move |&bytes| Batch {
                direction,
                bytes,
                target: options.nr_tests,
                samples: Series::default(),
                failures: 0,
                finished: false,
            })
        })
        .collect();
        Self {
            host: host.into(),
            metadata: None,
            latency: Series::default(),
            latency_target: options.nr_latency_tests,
            latency_attempts: 0,
            download: Series::default(),
            upload: Series::default(),
            batches,
            stage: Stage::Connecting,
            errors: vec![],
            retry_until: None,
            outcome: None,
            started: Instant::now(),
            finished: None,
            stopping: false,
            view: View::Overview,
            offset: 0,
        }
    }

    pub fn apply(&mut self, update: Update) {
        let event = match update {
            Update::Run(event) => event,
            Update::Finished(outcome) => {
                self.outcome = Some(outcome);
                self.finished = Some(Instant::now());
                self.stage = Stage::Done;
                self.retry_until = None;
                return;
            }
        };
        match event {
            RunEvent::Metadata(metadata) => self.metadata = Some(metadata),
            RunEvent::LatencyStarted { target } => {
                self.stage = Stage::Latency;
                self.latency_target = target;
            }
            RunEvent::LatencyAttempt { ms } => {
                self.latency_attempts += 1;
                if let Some(ms) = ms {
                    self.latency.push(ms);
                }
            }
            RunEvent::PayloadStarted {
                direction, bytes, ..
            } => {
                if let Some(index) = self
                    .batches
                    .iter()
                    .position(|batch| batch.direction == direction && batch.bytes == bytes)
                {
                    self.stage = Stage::Transfer(index);
                    self.retry_until = None;
                }
            }
            RunEvent::ThroughputSample { mbps } => {
                if let Stage::Transfer(index) = self.stage {
                    let batch = &mut self.batches[index];
                    batch.samples.push(mbps);
                    match batch.direction {
                        TestType::Download => self.download.push(mbps),
                        TestType::Upload => self.upload.push(mbps),
                    }
                    self.retry_until = None;
                }
            }
            RunEvent::Error(error) => {
                if error.payload_size.is_some() {
                    if let Stage::Transfer(index) = self.stage {
                        self.batches[index].failures += 1;
                    }
                }
                self.errors.push(error);
            }
            RunEvent::RetryWait(delay) => self.retry_until = Instant::now().checked_add(delay),
            RunEvent::PayloadFinished(stats) => {
                if let Stage::Transfer(index) = self.stage {
                    self.batches[index].failures = stats.skipped;
                    self.batches[index].finished = true;
                }
                self.retry_until = None;
            }
            _ => {}
        }
    }

    pub fn elapsed(&self) -> Duration {
        self.finished
            .unwrap_or_else(Instant::now)
            .duration_since(self.started)
    }

    pub fn switch_view(&mut self, step: isize) {
        let current = self.view as isize;
        self.view = View::ALL[(current + step).rem_euclid(View::ALL.len() as isize) as usize];
        self.offset = 0;
    }

    pub fn scroll(&mut self, step: isize) {
        let max = match self.view {
            View::Overview => return,
            View::Samples => self.batches.len(),
            View::Events => self.errors.len().saturating_sub(1),
        };
        self.offset = self.offset.saturating_add_signed(step).min(max);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_measurement_order_for_jitter_and_sorted_values_for_percentiles() {
        let mut series = Series::default();
        assert_eq!(series.p90(), None);
        assert_eq!(series.jitter(), None);
        for value in [7.0, 1.0, 9.0, 3.0, 5.0, f64::NAN] {
            series.push(value);
        }
        assert_eq!(series.jitter(), Some(5.5));
        assert_eq!(series.distribution(), Some([1.0, 3.0, 5.0, 7.0, 9.0]));
        assert_eq!(series.p90(), Some(9.0));
        for value in [4.0, 6.0, 10.0, 11.0, 12.0] {
            series.push(value);
        }
        assert_eq!(series.p90(), Some(11.0));
    }
}
