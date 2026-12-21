use regex::Regex;
use reqwest::header::HeaderMap;
use std::{sync::LazyLock, time::Duration};

static DURATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:(cf(?:Request|Req)(?:Duration|Dur))|cfSpeed[a-z]*);\s*dur=([0-9.]+)\s*(?:;|$)",
    )
    .unwrap()
});
static RTT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[?&]rtt=([0-9]+)(?:[&"]|$)"#).unwrap());

pub(super) struct ServerTiming {
    processing: Option<Duration>,
    rtt: Option<Duration>,
}

impl ServerTiming {
    pub(super) fn from_headers(headers: &HeaderMap) -> Self {
        Self::parse(
            headers
                .get_all("server-timing")
                .iter()
                .filter_map(|v| v.to_str().ok()),
        )
    }

    pub(super) fn parse<'a>(fields: impl IntoIterator<Item = &'a str>) -> Self {
        let mut legacy = None;
        let mut components = Duration::ZERO;
        let mut rtt = None;
        for field in fields {
            // Intermediaries may combine several header lines into one list.
            let mut quoted = false;
            let mut escaped = false;
            for metric in field
                .split(|c| {
                    if escaped {
                        escaped = false;
                        return false;
                    }
                    if quoted && c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        quoted = !quoted;
                    }
                    c == ',' && !quoted
                })
                .map(str::trim)
            {
                if let Some(caps) = DURATION.captures(metric) {
                    let Ok(ms) = caps[2].parse::<f64>() else {
                        continue;
                    };
                    let Ok(duration) = Duration::try_from_secs_f64(ms / 1_000.0) else {
                        continue;
                    };
                    if caps.get(1).is_some() {
                        legacy = Some(duration);
                    } else {
                        components = components.saturating_add(duration);
                    }
                } else if metric.starts_with("cfL4;") {
                    if let Some(caps) = RTT.captures(metric) {
                        rtt = caps[1].parse().ok().map(Duration::from_micros);
                    }
                }
            }
        }
        // Cloudflare's total and its individual processing stages overlap.
        // Match the reference engine's 0.01 ms threshold for usable durations.
        let usable = |d: &Duration| *d > Duration::from_micros(10);
        let processing = legacy
            .filter(usable)
            .or_else(|| Some(components).filter(usable));
        Self { processing, rtt }
    }

    pub(super) fn latency_ms(&self, time_to_headers: Duration) -> Option<f64> {
        self.processing
            .map(|server| time_to_headers.saturating_sub(server))
            .or(self.rtt)
            .map(|latency| latency.as_secs_f64() * 1_000.0)
    }

    pub(super) fn download_duration(
        &self,
        time_to_headers: Duration,
        elapsed: Duration,
    ) -> Duration {
        // Server work precedes the response. Never remove body transfer time
        // or treat the connection's TCP RTT as a server processing cost.
        match self.processing {
            Some(server) if server < time_to_headers => elapsed - server,
            _ => elapsed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_and_field_boundaries_do_not_change_the_result() {
        let edge = "cfSpeedEdge;dur=3";
        let worker = "cfSpeedWorker;dur=26";
        let tcp = r#"cfL4;desc="?proto=TCP&rtt=12000""#;
        for fields in [[edge, worker, tcp], [tcp, worker, edge]] {
            let timing = ServerTiming::parse(fields);
            let headers = Duration::from_millis(50);
            assert_eq!(timing.latency_ms(headers), Some(21.0));
            assert_eq!(
                timing.download_duration(headers, Duration::from_millis(80)),
                Duration::from_millis(51)
            );
        }
    }

    #[test]
    fn legacy_total_takes_precedence_over_components() {
        for name in [
            "cfRequestDuration",
            "cfReqDur",
            "cfReqDuration",
            "cfRequestDur",
        ] {
            let total = format!("{name}; dur=4.5");
            let timing = ServerTiming::parse(["cfSpeedEdge;dur=3", &total]);
            assert_eq!(timing.processing, Some(Duration::from_micros(4500)));
        }
    }

    #[test]
    fn unrelated_or_implausible_timings_do_not_inflate_download_rates() {
        for field in [
            r#"cfL4;desc="?rtt=10000""#,
            r#"other;desc="x, cfSpeedEdge;dur=5, y""#,
            r#"other;desc="\", cfSpeedEdge;dur=5, y""#,
            "cfSpeedEdge;dur=5ms",
            "cfSpeedWorker;dur=1.2.3",
            "cfSpeedWorker;dur=80",
        ] {
            let elapsed = Duration::from_millis(100);
            let timing = ServerTiming::parse([field]);
            assert_eq!(
                timing.download_duration(Duration::from_millis(50), elapsed),
                elapsed
            );
        }
    }
}
