use crate::boxplot;
use crate::run::TransferReport;
use crate::speedtest::Metadata;
use crate::speedtest::TestType;
use crate::stdout;
use crate::OutputFormat;
use indexmap::IndexSet;
use serde::Serialize;
use std::{
    fmt::Display,
    io::{self, Write},
};

/// Decimal throughput unit used in human-readable output.
#[derive(Clone, Copy, Debug, Default)]
pub enum ThroughputUnit {
    /// Megabits per second (Mbit/s).
    #[default]
    Megabits,
    /// Megabytes per second (MB/s).
    Megabytes,
}

impl ThroughputUnit {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Megabits => "Mbit/s",
            Self::Megabytes => "MB/s",
        }
    }

    pub(crate) fn convert(self, mbits_per_second: f64) -> f64 {
        match self {
            Self::Megabits => mbits_per_second,
            Self::Megabytes => mbits_per_second / 8.0,
        }
    }

    fn display_stats(self, (min, q1, median, q3, max, avg): ThroughputStats) -> [f64; 6] {
        [min, q1, median, q3, max, avg].map(|rate| self.convert(rate))
    }
}

#[derive(Serialize)]
struct StatMeasurement {
    test_type: TestType,
    payload_size: usize,
    min: Option<f64>,
    q1: Option<f64>,
    median: Option<f64>,
    q3: Option<f64>,
    max: Option<f64>,
    avg: Option<f64>,
    attempts: u32,
    successes: u32,
    skipped: u32,
    target_successes: u32,
    // CSV rows stand alone. JSON carries this once at the top level instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    parallel: Option<u32>,
}

#[derive(Serialize)]
pub struct Measurement {
    pub test_type: TestType,
    pub payload_size: usize,
    pub mbit: f64,
}

#[derive(Serialize)]
pub struct LatencyMeasurement {
    pub avg_latency_ms: f64,
    pub min_latency_ms: f64,
    pub max_latency_ms: f64,
    pub latency_measurements: Vec<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PayloadAttemptStats {
    pub test_type: TestType,
    pub payload_size: usize,
    pub attempts: u32,
    pub successes: u32,
    pub skipped: u32,
    pub target_successes: u32,
}

impl Display for Measurement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:?}: \t{}\t-> {}",
            self.test_type,
            format_bytes(self.payload_size),
            self.mbit,
        )
    }
}

/// Shared column geometry for the persisted table and its temporary progress row.
pub(crate) mod transfer_columns {
    use super::{format_bytes_with_separator, TestType};

    const TEST_WIDTH: usize = 9;
    const PAYLOAD_WIDTH: usize = 7;
    const LABEL_WIDTH: usize = TEST_WIDTH + 1 + PAYLOAD_WIDTH;
    const DIVIDER_PAD: &str = "  ";
    const DIVIDER_WIDTH: usize = 2 * DIVIDER_PAD.len() + 1;
    pub(super) const RATE_WIDTH: usize = 8;
    const RATES_WIDTH: usize = 3 * RATE_WIDTH + 2;
    pub(crate) const SAMPLES_WIDTH: usize = 7;
    // The brackets replace the pipes, so the bar also takes the inner padding.
    pub(crate) const BAR_WIDTH: usize = RATES_WIDTH + 2 * DIVIDER_PAD.len();
    pub(crate) const BAR_OFFSET: usize = LABEL_WIDTH + DIVIDER_PAD.len();
    pub(crate) const ROW_WIDTH: usize =
        LABEL_WIDTH + 2 * DIVIDER_WIDTH + RATES_WIDTH + SAMPLES_WIDTH;

    fn label(test: &str, payload: &str) -> String {
        format!("{test:<TEST_WIDTH$} {payload:>PAYLOAD_WIDTH$}")
    }

    pub(crate) fn payload_label(test_type: TestType, bytes: usize) -> String {
        label(
            &format!("{test_type:?}"),
            &format_bytes_with_separator(bytes, " "),
        )
    }

    // Indicatif applies bar and count widths when drawing, not to the template text.
    pub(crate) fn live_row(label: &str, bar: &str, samples: &str) -> String {
        format!("{label}{DIVIDER_PAD}[{bar}]{DIVIDER_PAD}{samples}")
    }

    pub(super) fn completed_row(label: &str, [avg, min, max]: [&str; 3], samples: &str) -> String {
        format!(
            "{label}{DIVIDER_PAD}|{DIVIDER_PAD}{avg:>RATE_WIDTH$} {min:>RATE_WIDTH$} {max:>RATE_WIDTH$}{DIVIDER_PAD}|{DIVIDER_PAD}{samples:>SAMPLES_WIDTH$}"
        )
    }

    pub(super) fn header() -> String {
        completed_row(&label("Test", "Payload"), ["Avg", "Min", "Max"], "Samples")
    }
}

/// A running summary for interactive output. Each payload is rendered once.
pub(crate) struct TransferTable {
    verbose: bool,
    unit: ThroughputUnit,
    parallel: u32,
    started: bool,
}

impl TransferTable {
    pub(crate) fn new(verbose: bool, unit: ThroughputUnit, parallel: u32) -> Self {
        Self {
            verbose,
            unit,
            parallel,
            started: false,
        }
    }

    pub(crate) fn start(&mut self) {
        if !self.started {
            stdout::print(format_args!("{}", self.render_header()));
            self.started = true;
        }
    }

    fn render_header(&self) -> String {
        let mut header = transfer_columns::header();
        if self.verbose {
            header.push_str("  Attempts  Skipped");
        }
        let rule: String = header
            .chars()
            .map(|c| if c == '|' { '+' } else { '-' })
            .collect();
        let unit = self.unit.label();
        let parallel = self.parallel;
        let title = if parallel > 1 {
            format!("Speed test results ({unit}, {parallel} parallel streams)")
        } else {
            format!("Speed test results ({unit})")
        };
        format!("{title}\n\n{header}\n{rule}\n")
    }

    pub(crate) fn print_row(&self, attempts: &PayloadAttemptStats, samples: &[Measurement]) {
        stdout::print(format_args!("{}", self.render_row(attempts, samples)));
    }

    fn render_row(&self, attempts: &PayloadAttemptStats, samples: &[Measurement]) -> String {
        let stats = calc_stats(samples.iter().map(|sample| sample.mbit).collect())
            .map(|stats| self.unit.display_stats(stats));
        let [avg, min, max] = stats.map_or_else(
            || ["N/A".to_owned(), "N/A".to_owned(), "N/A".to_owned()],
            |[min, _, _, _, max, avg]| [avg, min, max].map(format_table_rate),
        );
        let label = transfer_columns::payload_label(attempts.test_type, attempts.payload_size);
        let count = format!("{}/{}", attempts.successes, attempts.target_successes);
        let mut output = transfer_columns::completed_row(&label, [&avg, &min, &max], &count);
        if self.verbose {
            output.push_str(&format!(
                " {:>9} {:>8}",
                attempts.attempts, attempts.skipped
            ));
        }
        output.push('\n');
        if self.verbose {
            if let Some([min, q1, median, q3, max, _]) = stats {
                let plot = boxplot::render_plot(min, q1, median, q3, max);
                output.push_str(&format!("{plot}\n\n"));
            }
        }
        output
    }
}

fn format_table_rate(rate: f64) -> String {
    let fixed = format!("{rate:.2}");
    if fixed.len() <= transfer_columns::RATE_WIDTH {
        fixed
    } else {
        // Keep separators aligned even for unusually fast local test runs.
        format!("{rate:.2e}")
    }
}

pub(crate) fn log_measurements(
    result: &TransferReport,
    payload_sizes: Vec<usize>,
    verbose: bool,
    output_format: OutputFormat,
    throughput_unit: ThroughputUnit,
) {
    let report = &result.report;
    let measurements = &report.measurements;
    let payload_attempt_stats = &report.payload_attempt_stats;
    if output_format == OutputFormat::StdOut {
        if result.parallel > 1 {
            stdout::print_line(format_args!(
                "\nSummary Statistics ({} parallel streams)",
                result.parallel
            ));
        } else {
            stdout::print_line(format_args!("\nSummary Statistics"));
        }
        let label = throughput_unit.label();
        let counts = if verbose {
            " | attempts/success/skipped"
        } else {
            ""
        };
        stdout::print_line(format_args!(
            "Type     Payload |  min/max/avg in {label}{counts}"
        ));
    }
    let mut stat_measurements: Vec<StatMeasurement> = Vec::new();
    let mut test_types = measurements
        .iter()
        .map(|m| m.test_type)
        .collect::<IndexSet<TestType>>();
    payload_attempt_stats
        .iter()
        .for_each(|stats| _ = test_types.insert(stats.test_type));

    test_types.iter().for_each(|test_type| {
        stat_measurements.extend(log_measurements_by_test_type(
            measurements,
            payload_attempt_stats,
            payload_sizes.clone(),
            verbose,
            output_format,
            throughput_unit,
            *test_type,
        ))
    });
    match output_format {
        OutputFormat::Csv => stdout::write(|stdout| {
            let mut writer = csv::Writer::from_writer(stdout);
            for mut measurement in stat_measurements {
                measurement.parallel = Some(result.parallel);
                writer
                    .serialize(measurement)
                    .map_err(|error| match error.into_kind() {
                        // csv's conversion to io::Error would hide BrokenPipe.
                        csv::ErrorKind::Io(error) => error,
                        kind => io::Error::other(format!("Failed to serialize CSV row: {kind:?}")),
                    })?;
            }
            writer.flush()
        }),
        OutputFormat::Json | OutputFormat::JsonPretty => {
            let output = compose_report_json(&stat_measurements, result);
            stdout::write(|stdout| {
                if output_format == OutputFormat::JsonPretty {
                    serde_json::to_writer_pretty(&mut *stdout, &output)?;
                } else {
                    serde_json::to_writer(&mut *stdout, &output)?;
                }
                writeln!(stdout)
            });
        }
        OutputFormat::StdOut | OutputFormat::None => {}
    }
}

fn compose_report_json(
    stat_measurements: &[StatMeasurement],
    result: &TransferReport,
) -> serde_json::Map<String, serde_json::Value> {
    let report = &result.report;
    let mut output = compose_output_json(stat_measurements, None, report.metadata.as_ref());
    output.insert("parallel".into(), result.parallel.into());
    output.insert(
        "metadata".into(),
        serde_json::to_value(&report.metadata).unwrap(),
    );
    output.insert(
        "latency_measurement".into(),
        serde_json::to_value(&report.latency).unwrap(),
    );
    output.insert(
        "status".into(),
        serde_json::to_value(report.status).unwrap(),
    );
    output.insert(
        "stop_reason".into(),
        serde_json::to_value(report.stop_reason).unwrap(),
    );
    output.insert(
        "errors".into(),
        serde_json::to_value(&report.errors).unwrap(),
    );
    output
}

fn compose_output_json(
    stat_measurements: &[StatMeasurement],
    latency_measurement: Option<&LatencyMeasurement>,
    metadata: Option<&Metadata>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut output = serde_json::Map::new();
    if let Some(metadata) = metadata {
        output.insert(
            "metadata".to_string(),
            serde_json::to_value(metadata).unwrap(),
        );
    }
    if let Some(latency) = latency_measurement {
        output.insert(
            "latency_measurement".to_string(),
            serde_json::to_value(latency).unwrap(),
        );
    }
    output.insert(
        "speed_measurements".to_string(),
        serde_json::to_value(stat_measurements).unwrap(),
    );
    output
}

fn log_measurements_by_test_type(
    measurements: &[Measurement],
    payload_attempt_stats: &[PayloadAttemptStats],
    payload_sizes: Vec<usize>,
    verbose: bool,
    output_format: OutputFormat,
    throughput_unit: ThroughputUnit,
    test_type: TestType,
) -> Vec<StatMeasurement> {
    let mut stat_measurements: Vec<StatMeasurement> = Vec::new();
    for payload_size in payload_sizes {
        let type_measurements: Vec<f64> = measurements
            .iter()
            .filter(|m| m.test_type == test_type)
            .filter(|m| m.payload_size == payload_size)
            .map(|m| m.mbit)
            .collect();
        let payload_attempt_stat = payload_attempt_stats
            .iter()
            .find(|stats| stats.test_type == test_type && stats.payload_size == payload_size);

        if type_measurements.is_empty() && payload_attempt_stat.is_none() {
            continue;
        }

        let attempts = payload_attempt_stat.map_or(0, |stats| stats.attempts);
        let successes = payload_attempt_stat.map_or(0, |stats| stats.successes);
        let skipped = payload_attempt_stat.map_or(0, |stats| stats.skipped);
        let target_successes = payload_attempt_stat.map_or(0, |stats| stats.target_successes);

        let formatted_payload = format_bytes(payload_size);
        let fmt_test_type = format!("{test_type:?}");

        if let Some(stats @ (min, q1, median, q3, max, avg)) = calc_stats(type_measurements) {
            stat_measurements.push(StatMeasurement {
                test_type,
                payload_size,
                min: Some(min),
                q1: Some(q1),
                median: Some(median),
                q3: Some(q3),
                max: Some(max),
                avg: Some(avg),
                attempts,
                successes,
                skipped,
                target_successes,
                parallel: None,
            });
            if output_format == OutputFormat::StdOut {
                let [min, q1, median, q3, max, avg] = throughput_unit.display_stats(stats);
                if verbose {
                    stdout::print_line(format_args!(
                        "{fmt_test_type:<9} {formatted_payload:<7}|  min {min:<7.2} max {max:<7.2} avg {avg:<7.2} | {attempts:>3}/{successes:>3}/{skipped:>3}"
                    ));
                } else {
                    stdout::print_line(format_args!(
                        "{fmt_test_type:<9} {formatted_payload:<7}|  min {min:<7.2} max {max:<7.2} avg {avg:<7.2}"
                    ));
                }
                if successes < target_successes {
                    stdout::print_line(format_args!(
                        "                    insufficient samples: collected {successes}/{target_successes} successful runs"
                    ));
                }
                if verbose {
                    let plot = boxplot::render_plot(min, q1, median, q3, max);
                    stdout::print_line(format_args!("{plot}\n"));
                }
            }
        } else {
            stat_measurements.push(StatMeasurement {
                test_type,
                payload_size,
                min: None,
                q1: None,
                median: None,
                q3: None,
                max: None,
                avg: None,
                attempts,
                successes,
                skipped,
                target_successes,
                parallel: None,
            });
            if output_format == OutputFormat::StdOut {
                if verbose {
                    stdout::print_line(format_args!(
                        "{fmt_test_type:<9} {formatted_payload:<7}|  min N/A     max N/A     avg N/A     | {attempts:>3}/{successes:>3}/{skipped:>3} (insufficient samples)"
                    ));
                } else {
                    stdout::print_line(format_args!(
                        "{fmt_test_type:<9} {formatted_payload:<7}|  min N/A     max N/A     avg N/A     (insufficient samples)"
                    ));
                }
            }
        }
    }

    stat_measurements
}

type ThroughputStats = (f64, f64, f64, f64, f64, f64);

fn calc_stats(mbit_measurements: Vec<f64>) -> Option<ThroughputStats> {
    log::debug!("calc_stats for mbit_measurements {mbit_measurements:?}");
    let length = mbit_measurements.len();
    if length == 0 {
        return None;
    }

    let mut sorted_data = mbit_measurements.clone();
    sorted_data.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Less));

    if length == 1 {
        return Some((
            sorted_data[0],
            sorted_data[0],
            sorted_data[0],
            sorted_data[0],
            sorted_data[0],
            sorted_data[0],
        ));
    }

    if length < 4 {
        return Some((
            *sorted_data.first().unwrap(),
            *sorted_data.first().unwrap(),
            median(&sorted_data),
            *sorted_data.last().unwrap(),
            *sorted_data.last().unwrap(),
            mbit_measurements.iter().sum::<f64>() / mbit_measurements.len() as f64,
        ));
    }

    // Median of each half, excluding the middle sample for odd lengths.
    let q1 = median(&sorted_data[..length / 2]);
    let q3 = median(&sorted_data[length.div_ceil(2)..]);

    Some((
        *sorted_data.first().unwrap(),
        q1,
        median(&sorted_data),
        q3,
        *sorted_data.last().unwrap(),
        mbit_measurements.iter().sum::<f64>() / mbit_measurements.len() as f64,
    ))
}

fn median(data: &[f64]) -> f64 {
    let length = data.len();
    if length.is_multiple_of(2) {
        (data[length / 2 - 1] + data[length / 2]) / 2.0
    } else {
        data[length / 2]
    }
}

pub(crate) fn format_bytes(bytes: usize) -> String {
    format_bytes_with_separator(bytes, "")
}

fn format_bytes_with_separator(bytes: usize, separator: &str) -> String {
    match bytes {
        1_000..=999_999 => format!("{}{separator}KB", bytes / 1_000),
        1_000_000..=999_999_999 => format!("{}{separator}MB", bytes / 1_000_000),
        _ => format!("{bytes} bytes"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_table_aligns_dividers_and_keeps_partial_and_empty_payloads() {
        let table = TransferTable::new(false, ThroughputUnit::Megabits, 1);
        let partial = PayloadAttemptStats {
            test_type: TestType::Download,
            payload_size: 100_000,
            attempts: 3,
            successes: 2,
            skipped: 1,
            target_successes: 3,
        };
        let samples = [12.5, 19.5].map(|mbit| Measurement {
            test_type: partial.test_type,
            payload_size: partial.payload_size,
            mbit,
        });
        let header = table.render_header();
        assert_eq!(
            header.lines().collect::<Vec<_>>(),
            [
                "Speed test results (Mbit/s)",
                "",
                "Test      Payload  |       Avg      Min      Max  |  Samples",
                "-------------------+------------------------------+---------",
            ]
        );
        assert_eq!(
            table.render_row(&partial, &samples),
            "Download   100 KB  |     16.00    12.50    19.50  |      2/3\n"
        );
        let empty = PayloadAttemptStats {
            test_type: TestType::Upload,
            payload_size: 1_000_000,
            attempts: 1,
            successes: 0,
            skipped: 1,
            target_successes: 3,
        };
        assert_eq!(
            table.render_row(&empty, &[]),
            "Upload       1 MB  |       N/A      N/A      N/A  |      0/3\n"
        );
    }

    #[test]
    fn byte_display_converts_table_statistics_and_boxplot_axis() {
        let table = TransferTable::new(true, ThroughputUnit::Megabytes, 1);
        let attempts = PayloadAttemptStats {
            test_type: TestType::Download,
            payload_size: 100_000,
            attempts: 2,
            successes: 2,
            skipped: 0,
            target_successes: 2,
        };
        let samples = [60.0, 100.0].map(|mbit| Measurement {
            test_type: attempts.test_type,
            payload_size: attempts.payload_size,
            mbit,
        });
        assert!(table
            .render_header()
            .starts_with("Speed test results (MB/s)\n"));
        let row = table.render_row(&attempts, &samples);
        let mut lines = row.lines();
        assert_eq!(
            lines.next().unwrap().split_whitespace().collect::<Vec<_>>(),
            ["Download", "100", "KB", "|", "10.00", "7.50", "12.50", "|", "2/2", "2", "0"]
        );
        let axis = lines.nth(1).unwrap();
        assert_eq!(
            axis.split_whitespace().collect::<Vec<_>>(),
            ["7.50", "10.00", "12.50"]
        );
    }

    #[test]
    fn machine_statistics_always_use_megabits() {
        let sample = Measurement {
            test_type: TestType::Download,
            payload_size: 100_000,
            mbit: 100.0,
        };
        for format in [
            OutputFormat::Csv,
            OutputFormat::Json,
            OutputFormat::JsonPretty,
        ] {
            let stats = log_measurements_by_test_type(
                std::slice::from_ref(&sample),
                &[],
                vec![sample.payload_size],
                false,
                format,
                ThroughputUnit::Megabytes,
                sample.test_type,
            );
            assert_eq!(stats.len(), 1);
            let stat = &stats[0];
            assert_eq!(
                [stat.min, stat.q1, stat.median, stat.q3, stat.max, stat.avg],
                [Some(100.0); 6]
            );
        }
    }

    #[test]
    fn live_bar_brackets_replace_table_dividers() {
        use transfer_columns::{BAR_OFFSET, BAR_WIDTH, ROW_WIDTH, SAMPLES_WIDTH};
        let label = transfer_columns::payload_label(TestType::Download, 10_000_000);
        let bar = "-".repeat(BAR_WIDTH);
        let row = transfer_columns::live_row(&label, &bar, &format!("{:>SAMPLES_WIDTH$}", "2/10"));
        let header = transfer_columns::header();
        assert_eq!(row.find('['), Some(BAR_OFFSET));
        assert_eq!(row.find('['), header.find('|'));
        assert_eq!(row.find(']'), header.rfind('|'));
        assert_eq!(row.len(), ROW_WIDTH);
        assert_eq!(row.len(), header.len());
    }

    #[test]
    fn large_rates_do_not_widen_columns() {
        assert_eq!(format_table_rate(100_000.0), "1.00e5");
        assert_eq!(format_table_rate(99_999.0), "99999.00");
    }

    #[test]
    fn test_format_bytes() {
        assert_eq!(format_bytes(500), "500 bytes");
        assert_eq!(format_bytes(1_000), "1KB");
        assert_eq!(format_bytes(100_000), "100KB");
        assert_eq!(format_bytes(999_999), "999KB");
        assert_eq!(format_bytes(1_000_000), "1MB");
        assert_eq!(format_bytes(25_000_000), "25MB");
        assert_eq!(format_bytes(100_000_000), "100MB");
        assert_eq!(format_bytes(999_999_999), "999MB");
        assert_eq!(format_bytes(1_000_000_000), "1000000000 bytes");
    }

    #[test]
    fn test_measurement_display() {
        let measurement = Measurement {
            test_type: TestType::Download,
            payload_size: 1_000_000,
            mbit: 50.5,
        };

        let display_str = format!("{measurement}");
        assert!(display_str.contains("Download"));
        assert!(display_str.contains("1MB"));
        assert!(display_str.contains("50.5"));
    }

    #[test]
    fn test_calc_stats_empty() {
        assert_eq!(calc_stats(vec![]), None);
    }

    #[test]
    fn test_calc_stats_single_value() {
        let result = calc_stats(vec![10.0]).unwrap();
        assert_eq!(result, (10.0, 10.0, 10.0, 10.0, 10.0, 10.0));
    }

    #[test]
    fn test_calc_stats_two_values() {
        let result = calc_stats(vec![10.0, 20.0]).unwrap();
        assert_eq!(result.0, 10.0); // min
        assert_eq!(result.4, 20.0); // max
        assert_eq!(result.2, 15.0); // median
        assert_eq!(result.5, 15.0); // avg
    }

    #[test]
    fn test_calc_stats_multiple_values() {
        let result = calc_stats(vec![1.0, 2.0, 3.0, 4.0, 5.0]).unwrap();
        assert_eq!(result.0, 1.0); // min
        assert_eq!(result.4, 5.0); // max
        assert_eq!(result.2, 3.0); // median
        assert_eq!(result.5, 3.0); // avg
    }

    #[test]
    fn test_calc_stats_unsorted() {
        let result = calc_stats(vec![5.0, 1.0, 3.0, 2.0, 4.0]).unwrap();
        assert_eq!(result.0, 1.0); // min
        assert_eq!(result.4, 5.0); // max
        assert_eq!(result.2, 3.0); // median
        assert_eq!(result.5, 3.0); // avg
    }

    #[test]
    fn test_median_odd_length() {
        assert_eq!(median(&[1.0, 2.0, 3.0]), 2.0);
        assert_eq!(median(&[1.0, 2.0, 3.0, 4.0, 5.0]), 3.0);
    }

    #[test]
    fn test_median_even_length() {
        assert_eq!(median(&[1.0, 2.0]), 1.5);
        assert_eq!(median(&[1.0, 2.0, 3.0, 4.0]), 2.5);
    }

    #[test]
    fn test_median_single_value() {
        assert_eq!(median(&[5.0]), 5.0);
    }

    #[test]
    fn test_compose_output_json_includes_metadata() {
        let stat_measurements = vec![StatMeasurement {
            test_type: TestType::Download,
            payload_size: 100_000,
            min: Some(1.0),
            q1: Some(1.5),
            median: Some(2.0),
            q3: Some(2.5),
            max: Some(3.0),
            avg: Some(2.0),
            attempts: 3,
            successes: 3,
            skipped: 0,
            target_successes: 3,
            parallel: None,
        }];
        let latency = LatencyMeasurement {
            avg_latency_ms: 10.0,
            min_latency_ms: 9.0,
            max_latency_ms: 11.0,
            latency_measurements: vec![9.0, 10.0, 11.0],
        };
        let metadata = Metadata {
            country: "Country".to_string(),
            ip: "127.0.0.1".to_string(),
            colo: "ABC".to_string(),
        };

        let output =
            super::compose_output_json(&stat_measurements, Some(&latency), Some(&metadata));

        let metadata_value = output.get("metadata").expect("metadata missing");
        let metadata_obj = metadata_value.as_object().expect("metadata not an object");
        assert_eq!(
            metadata_obj.get("country").and_then(|v| v.as_str()),
            Some("Country")
        );
        assert_eq!(
            metadata_obj.get("ip").and_then(|v| v.as_str()),
            Some("127.0.0.1")
        );
        assert_eq!(
            metadata_obj.get("colo").and_then(|v| v.as_str()),
            Some("ABC")
        );

        assert!(output.get("latency_measurement").is_some());
        assert!(output.get("speed_measurements").is_some());

        let keys: Vec<&str> = output.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            vec!["metadata", "latency_measurement", "speed_measurements"]
        );
    }
}

#[cfg(test)]
mod p1_regressions {
    use super::*;

    #[test]
    fn p1_quartiles_exclude_middle_sample_consistently() {
        let (_, q1, median, q3, _, _) = calc_stats(vec![1., 2., 3., 4., 5.]).unwrap();
        assert_eq!((q1, median, q3), (1.5, 3., 4.5));
    }

    #[test]
    fn p1_quartiles_are_symmetric_for_odd_and_even_samples() {
        for count in 2..20 {
            let values = (1..=count).map(f64::from).collect();
            let (_, q1, median, q3, _, _) = calc_stats(values).unwrap();
            assert_eq!(median - q1, q3 - median, "count={count}");
        }
        assert_eq!(calc_stats(vec![7.; 5]).unwrap(), (7., 7., 7., 7., 7., 7.));
    }
}
