mod support;

use serde_json::Value;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::{Response, Server};

fn run_piped(server: &Server, args: &[&str]) -> Output {
    support::finish(
        server.command(args).spawn().unwrap(),
        Duration::from_secs(4),
    )
}

fn json(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{error}: stdout={}, stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[test]
fn all_speed_samples_failed_is_nonzero() {
    let server = Server::new(|path| {
        if path.starts_with("/__down") {
            Response::new(403, "forbidden")
        } else {
            Response::normal(path)
        }
    });
    let output = run_piped(&server, &[]);
    assert_eq!(output.status.code(), Some(1));
    let report = json(&output);
    assert_eq!(report["status"], "failed");
    assert_eq!(report["speed_measurements"][0]["successes"], 0);
    assert_eq!(report["errors"][0]["status_code"], 403);
    assert!(!output.stderr.is_empty());
}

#[test]
fn latency_http_errors_are_not_samples() {
    let server = Server::new(|path| {
        if path == "/__down?bytes=0" {
            Response::new(503, "unavailable")
        } else {
            Response::normal(path)
        }
    });
    let output = run_piped(&server, &["--nr-latency-tests", "2"]);
    let report = json(&output);
    assert_eq!(report["latency_measurement"]["successes"], 0);
    assert_eq!(report["latency_measurement"]["attempts"], 2);
    assert_eq!(report["latency_measurement"]["status"], "failed");
    assert!(report["latency_measurement"]["avg_latency_ms"].is_null());
    assert_eq!(report["status"], "partial");
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn failed_latency_is_na_in_human_output() {
    let server = Server::new(|path| {
        let mut response = Response::normal(path);
        response.disconnect = path == "/__down?bytes=0";
        response
    });
    let output = run_piped(&server, &["--nr-latency-tests", "2", "-o", "stdout"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("latency N/A"), "{text}");
    assert!(!text.contains("latency 0.00"));
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn redirected_human_output_has_no_progress() {
    let downloads = AtomicUsize::new(0);
    let server = Server::new(move |path| {
        if path == "/__down?bytes=100000" && downloads.fetch_add(1, Ordering::SeqCst) < 2 {
            let mut response = Response::new(429, "retry");
            response.headers.push(("Retry-After".into(), "0".into()));
            response
        } else {
            Response::normal(path)
        }
    });
    let output = server
        .command(&["--nr-latency-tests", "2", "-o", "stdout"])
        .env("TERM", "xterm")
        .env("RUST_LOG", "off")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(stdout.contains("Avg GET request latency"), "{stdout}");
    assert!(stdout.contains("Summary Statistics\n"), "{stdout}");
    assert!(stdout.contains("min/max/avg in Mbit/s"), "{stdout}");
    assert!(!stdout.contains("Speed test results (Mbit/s)"), "{stdout}");
    assert_eq!(
        stderr.trim(),
        "Run complete — all attempted sample targets met.\n  Download 100 KB: recovered on retry (1/1 samples) — 2 × HTTP 429",
    );
    for text in [&stdout, &stderr] {
        assert!(!text.contains(['\r', '\x1b']), "{text:?}");
        assert!(!text.contains("retrying in"), "{text:?}");
    }
}

#[test]
fn redirected_bytes_output_labels_throughput_without_redraws() {
    let server = Server::new(Response::normal);
    let output = server
        .command(&[
            "--bytes",
            "-o",
            "stdout",
            "--verbose",
            "--nr-latency-tests",
            "1",
        ])
        .env("TERM", "xterm")
        .env("RUST_LOG", "off")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(
        stdout.contains("min/max/avg in MB/s | attempts/success/skipped"),
        "{stdout}"
    );
    assert!(stdout.contains("Download  100KB"), "{stdout}");
    assert!(
        stdout.contains("Avg GET request latency") && stdout.contains("ms"),
        "{stdout}"
    );
    assert!(!stdout.contains("Mbit/s"), "{stdout}");
    assert!(!stdout.contains("Last sample:"), "{stdout}");
    assert!(!stdout.contains(['\r', '\x1b']), "{stdout:?}");
    assert!(stderr.is_empty(), "{stderr}");
}

#[test]
fn bytes_is_rejected_with_machine_readable_output_before_any_request() {
    let requests = Arc::new(AtomicUsize::new(0));
    let observed = requests.clone();
    let server = Server::new(move |path| {
        observed.fetch_add(1, Ordering::SeqCst);
        Response::normal(path)
    });
    for format in ["csv", "json", "json-pretty"] {
        let output = run_piped(&server, &["--bytes", "-o", format]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{format}: {stderr}");
        assert!(
            stderr.contains("--bytes is only available with human-readable output"),
            "{format}: {stderr}"
        );
        assert!(output.stdout.is_empty(), "{format}");
    }
    assert_eq!(requests.load(Ordering::SeqCst), 0);
}

#[test]
fn human_output_explains_partial_results() {
    let downloads = AtomicUsize::new(0);
    let server = Server::new(move |path| {
        if path == "/__down?bytes=100000" && downloads.fetch_add(1, Ordering::SeqCst) > 0 {
            Response::new(403, "forbidden")
        } else {
            Response::normal(path)
        }
    });
    let output = server
        .command(&["-n", "2", "-o", "stdout"])
        .env("RUST_LOG", "off")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).trim(),
        "Run partial — completed samples are shown above.\n  Download 100 KB: stopped short (1/2 samples) — HTTP 403",
    );
}

#[test]
fn clean_human_output_needs_no_outcome_heading() {
    let server = Server::new(Response::normal);
    let output = server
        .command(&["-o", "stdout"])
        .env("RUST_LOG", "off")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn metadata_errors_are_optional_and_explicit() {
    for (status, body, disconnect) in [
        (503, "unavailable", false),
        (200, "ip=not-an-ip\ncolo=\n", false),
        (200, "", true),
    ] {
        let server = Server::new(move |path| {
            if path == "/cdn-cgi/trace" {
                let mut r = Response::new(status, body);
                r.disconnect = disconnect;
                r
            } else {
                Response::normal(path)
            }
        });
        let output = run_piped(&server, &[]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report = json(&output);
        assert!(report["metadata"].is_null(), "{report}");
        assert_eq!(report["status"], "complete");
        assert_eq!(report["errors"][0]["stage"], "metadata");
        assert!(!output.stderr.is_empty());
    }
}

#[test]
fn partial_samples_have_distinct_exit_and_keep_results() {
    let count = AtomicUsize::new(0);
    let server = Server::new(move |path| {
        if path.starts_with("/__down") && count.fetch_add(1, Ordering::SeqCst) > 0 {
            Response::new(403, "forbidden")
        } else {
            Response::normal(path)
        }
    });
    let output = run_piped(&server, &["-n", "2"]);
    assert_eq!(output.status.code(), Some(3));
    let report = json(&output);
    assert_eq!(report["status"], "partial");
    assert_eq!(report["speed_measurements"][0]["successes"], 1);
    assert!(report["speed_measurements"][0]["avg"].as_f64().unwrap() > 0.0);
}

#[test]
fn success_and_disabled_latency_are_explicit() {
    let server = Server::new(Response::normal);
    let output = run_piped(&server, &[]);
    assert_eq!(output.status.code(), Some(0));
    let report = json(&output);
    assert_eq!(report["status"], "complete");
    assert_eq!(report["latency_measurement"]["status"], "disabled");
    assert_eq!(report["latency_measurement"]["attempts"], 0);
}

#[test]
fn valid_zero_latency_is_preserved() {
    let server = Server::new(|path| {
        let mut response = Response::normal(path);
        if path == "/__down?bytes=0" {
            response
                .headers
                .push(("Server-Timing".into(), "cfL4;desc=\"?rtt=0\"".into()));
        }
        response
    });
    let output = run_piped(&server, &["--nr-latency-tests", "1"]);
    let report = json(&output);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(report["latency_measurement"]["status"], "complete");
    assert_eq!(report["latency_measurement"]["successes"], 1);
    assert_eq!(report["latency_measurement"]["avg_latency_ms"], 0.0);
}

#[test]
fn refuses_retry_after_beyond_budget() {
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    let server = Server::new(move |path| {
        if path.starts_with("/__down") {
            observed.fetch_add(1, Ordering::SeqCst);
            let mut r = Response::new(429, "retry later");
            r.headers.push(("Retry-After".into(), "86400".into()));
            r
        } else {
            Response::normal(path)
        }
    });
    let output = run_piped(&server, &["--max-retry-wait", "1"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(json(&output)["stop_reason"], "retry_budget");
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn deadline_bounds_body_reads() {
    let server = Server::new(|path| {
        let mut r = Response::normal(path);
        if path.starts_with("/__down") {
            // The fixture's watchdog fails the test if the CLI waits for the body.
            r.delay = Duration::MAX;
        }
        r
    });
    let output = run_piped(&server, &["--max-duration", "1"]);
    assert_eq!(output.status.code(), Some(1));
    let report = json(&output);
    assert_eq!(report["stop_reason"], "deadline");
    assert_eq!(report["speed_measurements"][0]["successes"], 0);
}

#[test]
fn upload_body_timeout_is_not_success() {
    let server = Server::new(|path| {
        let mut response = Response::normal(path);
        if path == "/__up" {
            response.delay = Duration::MAX;
        }
        response
    });
    for parallel in ["1", "3"] {
        let output = run_piped(
            &server,
            &[
                "--upload-only",
                "--max-duration",
                "1",
                "--parallel",
                parallel,
            ],
        );
        let report = json(&output);
        assert_eq!(report["speed_measurements"][0]["successes"], 0, "{report}");
        assert_eq!(report["stop_reason"], "deadline");
        assert_eq!(output.status.code(), Some(1));
    }
}

#[test]
fn metadata_body_is_covered_by_overall_deadline() {
    let requests = Arc::new(AtomicUsize::new(0));
    let observed = requests.clone();
    let server = Server::new(move |path| {
        observed.fetch_add(1, Ordering::SeqCst);
        let mut r = Response::normal(path);
        if path == "/cdn-cgi/trace" {
            r.delay = Duration::MAX;
        }
        r
    });
    let output = run_piped(&server, &["--max-duration", "1"]);
    assert_eq!(output.status.code(), Some(1));
    let report = json(&output);
    assert_eq!(report["stop_reason"], "deadline");
    assert!(report["metadata"].is_null());
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

#[test]
fn latency_rejects_truncated_body_and_retains_valid_samples() {
    let latency_count = AtomicUsize::new(0);
    let server = Server::new(move |path| {
        let mut response = Response::normal(path);
        if path == "/__down?bytes=0" && latency_count.fetch_add(1, Ordering::SeqCst) == 0 {
            response.body = b"x".to_vec();
            response.declared_length = Some(4);
        }
        response
    });
    let output = run_piped(&server, &["--nr-latency-tests", "2"]);
    let report = json(&output);
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(report["latency_measurement"]["attempts"], 2);
    assert_eq!(report["latency_measurement"]["successes"], 1);
    assert_eq!(
        report["latency_measurement"]["errors"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(report["latency_measurement"]["status"], "partial");
    assert!(
        report["latency_measurement"]["avg_latency_ms"]
            .as_f64()
            .unwrap()
            >= 0.0
    );
}

#[test]
fn recovered_retry_is_complete_and_keeps_error_history() {
    let count = AtomicUsize::new(0);
    let server = Server::new(move |path| {
        if path.starts_with("/__down") && count.fetch_add(1, Ordering::SeqCst) == 0 {
            let mut response = Response::new(429, "retry");
            response.headers.push(("Retry-After".into(), "0".into()));
            response
        } else {
            Response::normal(path)
        }
    });
    let output = run_piped(&server, &[]);
    let report = json(&output);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(report["status"], "complete");
    assert_eq!(report["speed_measurements"][0]["attempts"], 2);
    assert_eq!(report["speed_measurements"][0]["successes"], 1);
    assert_eq!(report["errors"][0]["status_code"], 429);
}

#[test]
fn csv_failures_keep_stdout_parseable() {
    let server = Server::new(|path| {
        if path.starts_with("/__down") {
            Response::new(403, "forbidden")
        } else {
            Response::normal(path)
        }
    });
    let output = run_piped(&server, &["-o", "csv"]);
    assert_eq!(output.status.code(), Some(1));
    let mut reader = csv::Reader::from_reader(output.stdout.as_slice());
    assert_eq!(reader.headers().unwrap().get(0), Some("test_type"));
    let success_column = reader
        .headers()
        .unwrap()
        .iter()
        .position(|name| name == "successes")
        .unwrap();
    let records: Vec<_> = reader.records().collect::<Result<_, _>>().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].get(success_column), Some("0"));
    assert!(!output.stderr.is_empty());
}

#[cfg(unix)]
#[test]
fn cancellation_preserves_completed_samples() {
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    let server = Server::new(move |path| {
        if path.starts_with("/__down") && observed.fetch_add(1, Ordering::SeqCst) > 0 {
            let mut r = Response::new(429, "retry later");
            r.headers.push(("Retry-After".into(), "2".into()));
            r
        } else {
            Response::normal(path)
        }
    });
    let mut child = server.command(&["-n", "2"]).spawn().unwrap();
    let start = Instant::now();
    while count.load(Ordering::SeqCst) < 2 {
        if start.elapsed() > Duration::from_secs(2) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("CLI did not reach retry");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(std::process::Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap()
        .success());
    let output = support::finish(child, Duration::from_secs(1));
    assert_eq!(output.status.code(), Some(130));
    let report = json(&output);
    assert_eq!(report["stop_reason"], "cancelled");
    assert_eq!(report["speed_measurements"][0]["successes"], 1);
}

#[test]
fn invalid_ip_arguments_are_usage_errors() {
    for (flag, value, expected) in [
        ("--ipv4", "not-an-ip", "invalid IPv4 address"),
        ("--ipv6", "not-an-ip", "invalid IPv6 address"),
        // An IPv6 address is not valid for --ipv4 and vice versa.
        ("--ipv4", "::1", "invalid IPv4 address"),
        ("--ipv6", "127.0.0.1", "invalid IPv6 address"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_cfspeedtest"))
            .args([flag, value])
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(2),
            "unexpected exit status for {flag} {value}"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(expected),
            "missing '{expected}' for {flag} {value}: {stderr}"
        );
        assert!(stderr.contains("Usage:"), "{stderr}");
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn valid_ip_arguments_are_accepted() {
    let server = Server::new(Response::normal);
    for args in [&["--ipv4"][..], &["--ipv4", "127.0.0.1"]] {
        assert_eq!(run_piped(&server, args).status.code(), Some(0));
    }

    // Completion generation validates IPv6 without requiring network access.
    let output = Command::new(env!("CARGO_BIN_EXE_cfspeedtest"))
        .args(["--ipv6", "--generate-completion", "bash"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&output.stdout).contains("cfspeedtest"));
}

#[cfg(target_os = "linux")]
#[test]
fn client_initialization_errors_exit_cleanly() {
    let output = Command::new(env!("CARGO_BIN_EXE_cfspeedtest"))
        .args(["-o", "json"])
        .env("SSL_CERT_FILE", "/dev/null")
        .env("SSL_CERT_DIR", "/dev/null")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("Failed to initialize HTTP client"),
        "{stderr}"
    );
    assert!(stderr.contains("No CA certificates"), "{stderr}");
    assert!(output.stdout.is_empty());
}

#[test]
fn closed_stdout_preserves_a_successful_run() {
    let server = Server::new(Response::normal);
    for format in ["stdout", "json", "json-pretty", "csv"] {
        let output = run_with_closed_stdout(&mut server.command(&["-o", format]));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{format}: {stderr}");
        assert!(
            !stderr.contains("Failed to write to stdout"),
            "{format}: {stderr}"
        );
    }
}

#[test]
fn closed_stdout_preserves_a_failed_run() {
    let server = Server::new(|path| {
        if path.starts_with("/__down") {
            Response::new(403, "forbidden")
        } else {
            Response::normal(path)
        }
    });
    let output = run_with_closed_stdout(&mut server.command(&[]));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("Run status: Failed"), "{stderr}");
    assert!(!stderr.contains("Failed to write to stdout"), "{stderr}");
}

#[test]
fn help_version_and_completion_survive_closed_stdout() {
    for args in [
        &["--help"][..],
        &["--version"],
        &["--generate-completion", "bash"],
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cfspeedtest"));
        command.args(args);
        let output = run_with_closed_stdout(&mut command);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{args:?}: {stderr}");
        assert!(
            !stderr.contains("Failed to write to stdout"),
            "{args:?}: {stderr}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn unexpected_stdout_errors_exit_one_and_report_once() {
    let server = Server::new(Response::normal);
    let mut completion = Command::new(env!("CARGO_BIN_EXE_cfspeedtest"));
    completion.args(["--generate-completion", "bash"]);
    for mut command in [
        server.command(&["-o", "stdout"]),
        server.command(&["-o", "json"]),
        server.command(&["-o", "json-pretty"]),
        server.command(&["-o", "csv"]),
        completion,
    ] {
        let full = std::fs::File::options()
            .write(true)
            .open("/dev/full")
            .unwrap();
        let output = command.stdout(full).output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{command:?}: {stderr}");
        assert_eq!(
            stderr.matches("Failed to write to stdout").count(),
            1,
            "{command:?}: {stderr}"
        );
    }
}

fn run_with_closed_stdout(command: &mut Command) -> Output {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let child = command
        .stdout(writer)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    support::finish(child, Duration::from_secs(4))
}

#[test]
fn results_identify_stream_count_without_changing_per_stream_payloads() {
    let server = Server::new(Response::normal);
    for (args, parallel) in [(&[][..], 1), (&["--parallel", "3"][..], 3)] {
        for format in ["json", "json-pretty", "csv", "stdout"] {
            let output = run_piped(&server, &[args, &["-o", format]].concat());
            assert!(output.status.success(), "{output:?}");
            match format {
                "csv" => {
                    let mut reader = csv::Reader::from_reader(output.stdout.as_slice());
                    assert_eq!(
                        reader.headers().unwrap().iter().next_back(),
                        Some("parallel")
                    );
                    let row = reader.records().next().unwrap().unwrap();
                    assert_eq!(&row[1], "100000");
                    assert_eq!(row.iter().next_back().unwrap(), parallel.to_string());
                }
                "stdout" => {
                    let text = String::from_utf8(output.stdout).unwrap();
                    let heading = if parallel == 1 {
                        "Summary Statistics"
                    } else {
                        "Summary Statistics (3 parallel streams)"
                    };
                    assert!(text.lines().any(|line| line == heading), "{text}");
                }
                _ => {
                    let report = json(&output);
                    assert_eq!(report["parallel"], parallel);
                    let row = &report["speed_measurements"][0];
                    assert_eq!(row["payload_size"], 100_000);
                    assert!(row.get("parallel").is_none());
                }
            }
        }
    }
}

#[test]
fn parallel_rejects_zero_and_out_of_range_values() {
    for value in ["0", "65", "abc"] {
        let output = Command::new(env!("CARGO_BIN_EXE_cfspeedtest"))
            .args(["--parallel", value])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "--parallel {value}");
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn parallel_streams_overlap_across_repeated_batches() {
    // Withhold every response until all three requests have arrived. The CLI
    // watchdog catches a serialized batch without comparing wall-clock rates.
    let peers = Arc::new(std::sync::Barrier::new(3));
    let requests = Arc::new(AtomicUsize::new(0));
    let observed = requests.clone();
    let server = Server::new(move |path| {
        let mut response = Response::normal(path);
        if path == "/__down?bytes=100000" || path == "/__up" {
            observed.fetch_add(1, Ordering::SeqCst);
            response.wait_for_peers = Some(peers.clone());
        }
        response
    });
    for args in [
        &["--parallel", "3", "-n", "2"][..],
        &["--parallel", "3", "-n", "2", "--upload-only"],
    ] {
        let output = run_piped(&server, args);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let report = json(&output);
        let stats = &report["speed_measurements"][0];
        assert_eq!(stats["attempts"], 2);
        assert_eq!(stats["successes"], 2);
        assert_eq!(requests.swap(0, Ordering::SeqCst), 6);
    }
}

#[test]
fn parallel_upload_timing_excludes_response_body_delay() {
    let requests = Arc::new(AtomicUsize::new(0));
    let observed = requests.clone();
    let delay = Duration::from_millis(750);
    let server = Server::new(move |path| {
        if path == "/__up" {
            observed.fetch_add(1, Ordering::SeqCst);
            let mut response = Response::new(200, "ok");
            response.delay = delay;
            response
        } else {
            Response::normal(path)
        }
    });
    let output = run_piped(&server, &["--upload-only", "--parallel", "3"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(requests.load(Ordering::SeqCst), 3);
    let report = json(&output);
    let stats = &report["speed_measurements"][0];
    assert_eq!(stats["attempts"], 1);
    assert_eq!(stats["successes"], 1);
    let mbits_with_body_delay = 3.0 * 0.8 / delay.as_secs_f64();
    assert!(
        stats["avg"].as_f64().unwrap() > mbits_with_body_delay,
        "{stats}"
    );
}

#[test]
fn parallel_upload_preserves_early_429_and_retry_after() {
    let server = Server::with_early_response(Response::normal, |path, length| {
        // Reject a large upload without first reading it. Reading the complete
        // request can hide errors specific to an interrupted streaming body.
        (path == "/__up" && length == 10_000_000).then(|| {
            let mut response = Response::new(429, "retry later");
            response.headers.push(("Retry-After".into(), "60".into()));
            response
        })
    });
    let output = run_piped(
        &server,
        &[
            "--upload-only",
            "--parallel",
            "3",
            "-m",
            "10m",
            "--max-retry-wait",
            "1",
            "--disable-dynamic-max-payload-size",
        ],
    );
    let report = json(&output);
    assert_eq!(output.status.code(), Some(3), "{report}");
    assert_eq!(report["stop_reason"], "retry_budget", "{report}");
    let errors = report["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert!(errors.iter().all(|e| e["status_code"] == 429), "{errors:?}");
}

#[test]
fn parallel_upload_can_replay_body_on_redirect() {
    let redirected = Arc::new(AtomicUsize::new(0));
    let observed = redirected.clone();
    let server = Server::new(move |path| match path {
        "/__up" => {
            let mut response = Response::new(307, "");
            response
                .headers
                .push(("Location".into(), "/upload-target".into()));
            response
        }
        "/upload-target" => {
            observed.fetch_add(1, Ordering::SeqCst);
            Response::new(200, "ok")
        }
        _ => Response::normal(path),
    });
    let output = run_piped(&server, &["--upload-only", "--parallel", "3"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(redirected.load(Ordering::SeqCst), 3);
}

#[test]
fn parallel_batch_failure_counts_each_stream_and_retries() {
    // Two of the three streams in the first batch return 429; the batch is
    // not a sample, every failed stream is reported, and the retry succeeds.
    let requests = Arc::new(AtomicUsize::new(0));
    let observed = requests.clone();
    let server = Server::new(move |path| {
        if path.starts_with("/__down") {
            let attempt = observed.fetch_add(1, Ordering::SeqCst);
            if attempt < 2 {
                let mut r = Response::new(429, "retry later");
                r.headers.push(("Retry-After".into(), "0".into()));
                return r;
            }
        }
        Response::normal(path)
    });
    let output = run_piped(&server, &["--parallel", "3"]);
    assert_eq!(output.status.code(), Some(0));
    let report = json(&output);
    let stats = &report["speed_measurements"][0];
    assert_eq!(stats["attempts"], 2);
    assert_eq!(stats["successes"], 1);
    assert_eq!(stats["skipped"], 1);
    assert_eq!(report["errors"].as_array().unwrap().len(), 2);
    assert_eq!(requests.load(Ordering::SeqCst), 6);
    assert_eq!(report["status"], "complete");
}

#[test]
fn parallel_batch_fatal_stream_aborts_payload() {
    // One stream of the first batch returns 403 (non-retryable). The whole
    // batch is discarded, the payload is abandoned after one attempt, and the
    // failing stream is the only error recorded.
    let requests = Arc::new(AtomicUsize::new(0));
    let observed = requests.clone();
    let server = Server::new(move |path| {
        if path.starts_with("/__down") {
            let attempt = observed.fetch_add(1, Ordering::SeqCst);
            if attempt == 1 {
                return Response::new(403, "forbidden");
            }
        }
        Response::normal(path)
    });
    let output = run_piped(&server, &["--parallel", "3"]);
    assert_eq!(output.status.code(), Some(1));
    let report = json(&output);
    let stats = &report["speed_measurements"][0];
    assert_eq!(stats["attempts"], 1);
    assert_eq!(stats["successes"], 0);
    assert_eq!(stats["skipped"], 1);
    let errors = report["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["status_code"], 403);
    assert_eq!(report["status"], "failed");
    assert_eq!(report["parallel"], 3);
}
