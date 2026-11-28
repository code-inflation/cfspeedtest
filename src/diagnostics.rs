use cfspeedtest::run::{RunStatus, SpeedTestReport};
use cfspeedtest::speedtest::TestType;
use indexmap::IndexMap;
use std::io::{self, Write};

type Causes<'a> = IndexMap<(Option<u16>, &'a str), usize>;

pub(super) fn write_human(report: &SpeedTestReport, mut output: impl Write) -> io::Result<()> {
    if !report.errors.is_empty() {
        let headline = match report.status {
            RunStatus::Complete => "Run complete — all attempted sample targets met.",
            RunStatus::Partial => "Run partial — completed samples are shown above.",
            RunStatus::Failed => "Run failed — no valid throughput samples.",
        };
        writeln!(output, "\n{headline}")?;

        let mut groups = IndexMap::<(&str, Option<usize>), Causes<'_>>::new();
        for error in &report.errors {
            let causes = groups
                .entry((&error.stage, error.payload_size))
                .or_default();
            *causes
                .entry((error.error.status_code, &error.error.reason))
                .or_default() += 1;
        }

        for ((stage, bytes), causes) in groups {
            let causes = causes
                .into_iter()
                .map(|((code, reason), count)| format_cause(code, reason, count))
                .collect::<Vec<_>>()
                .join("; ");
            let test_type = match stage {
                "download" => Some(TestType::Download),
                "upload" => Some(TestType::Upload),
                _ => None,
            };
            if let (Some(test_type), Some(bytes)) = (test_type, bytes) {
                let payload = format_payload(bytes);
                if let Some(stats) = report
                    .payload_attempt_stats
                    .iter()
                    .find(|stats| stats.test_type == test_type && stats.payload_size == bytes)
                {
                    let done = stats.successes;
                    let target = stats.target_successes;
                    let outcome = if done == target {
                        "recovered on retry"
                    } else {
                        "stopped short"
                    };
                    writeln!(
                        output,
                        "  {test_type:?} {payload}: {outcome} ({done}/{target} samples) — {causes}"
                    )?;
                } else {
                    writeln!(output, "  {test_type:?} {payload}: {causes}")?;
                }
            } else if stage == "latency" {
                writeln!(
                    output,
                    "  Latency: {}/{} valid samples — {causes}",
                    report.latency.successes, report.latency.target_samples,
                )?;
            } else if stage == "metadata" {
                writeln!(output, "  Metadata unavailable — {causes}")?;
            } else {
                writeln!(output, "  {stage}: {causes}")?;
            }
        }
    }
    if let Some(reason) = report.stop_reason {
        writeln!(output, "Run stopped: {reason:?}")?;
    }
    Ok(())
}

fn format_cause(code: Option<u16>, reason: &str, count: usize) -> String {
    let cause = match code {
        Some(code)
            if matches!(
                reason,
                "retryable HTTP status" | "non-retryable HTTP status"
            ) =>
        {
            format!("HTTP {code}")
        }
        // reqwest's status errors already include the HTTP code and URL.
        Some(code) if !reason.starts_with("HTTP status ") => format!("HTTP {code}: {reason}"),
        _ => reason.to_owned(),
    };
    if count > 1 {
        format!("{count} × {cause}")
    } else {
        cause
    }
}

fn format_payload(bytes: usize) -> String {
    if bytes >= 1_000_000 && bytes.is_multiple_of(1_000_000) {
        format!("{} MB", bytes / 1_000_000)
    } else if bytes >= 1_000 && bytes.is_multiple_of(1_000) {
        format!("{} KB", bytes / 1_000)
    } else {
        format!("{bytes} bytes")
    }
}
