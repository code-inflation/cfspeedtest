mod dashboard;
mod diagnostics;

use cfspeedtest::measurements::ThroughputUnit;
use cfspeedtest::run::RunConfig;
use cfspeedtest::speedtest::speed_test_with_config_and_unit;
use cfspeedtest::stdout;
use cfspeedtest::{OutputFormat, SpeedTestCLIOptions};
use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};
use clap_complete::generate;
use std::error::Error;
use std::io::{self, IsTerminal, Write};
use std::net::IpAddr;
use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[derive(Parser)]
#[command(version, about = "Unofficial CLI for speed.cloudflare.com")]
struct CliOptions {
    #[command(flatten)]
    options: SpeedTestCLIOptions,
    /// Show human-readable throughput in MB/s instead of Mbit/s
    #[arg(long)]
    bytes: bool,
    /// Base URL of a compatible Cloudflare speed-test service
    #[arg(long, default_value = "https://speed.cloudflare.com")]
    server: reqwest::Url,
    /// Maximum total run duration in seconds
    #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u64).range(1..=86400))]
    max_duration: u64,
    /// Maximum cumulative retry wait in seconds
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(0..=86400))]
    max_retry_wait: u64,
    /// Open the experimental full-screen speed test dashboard
    #[arg(long, conflicts_with_all = ["output_format", "verbose", "completion", "bytes"])]
    tui: bool,
}

// clap_complete's generators assume writes succeed, so render into a buffer
// first and hand the result to the broken-pipe-aware writer.
fn print_completions<G: clap_complete::Generator>(gen: G, cmd: &mut clap::Command) {
    let mut buffer = Vec::new();
    generate(gen, cmd, cmd.get_name().to_string(), &mut buffer);
    stdout::write(|stdout| stdout.write_all(&buffer));
}

/// Keep a run's exit code unless an unexpected stdout write error occurred.
fn command_exit_code(status: u8) -> ExitCode {
    if status == 0 && stdout::write_failed() {
        ExitCode::FAILURE
    } else {
        ExitCode::from(status)
    }
}

/// Resolve `--ipv4`/`--ipv6` into a local address, rejecting values that parse
/// as an address of the wrong family.
fn local_address(options: &SpeedTestCLIOptions) -> Option<IpAddr> {
    let (flag, family, input, address) = if let Some(input) = &options.ipv4 {
        ("--ipv4", "IPv4", input, input.parse().map(IpAddr::V4))
    } else if let Some(input) = &options.ipv6 {
        ("--ipv6", "IPv6", input, input.parse().map(IpAddr::V6))
    } else {
        return None;
    };
    match address {
        Ok(address) => Some(address),
        Err(_) => CliOptions::command()
            .error(
                ErrorKind::ValueValidation,
                format!("invalid {family} address '{input}' for {flag}"),
            )
            .exit(),
    }
}

fn main() -> ExitCode {
    // The CLI reports run errors separately. Keep stderr available for live
    // progress unless the user enables diagnostic logging.
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("off")).init();
    let cli = CliOptions::parse();
    let options = cli.options;
    let human_output = options.output_format == OutputFormat::StdOut;
    if cli.bytes && !human_output {
        CliOptions::command()
            .error(
                ErrorKind::ArgumentConflict,
                "--bytes is only available with human-readable output (default or -o stdout)",
            )
            .exit();
    }
    let throughput_unit = if cli.bytes {
        ThroughputUnit::Megabytes
    } else {
        ThroughputUnit::Megabits
    };
    let local_address = local_address(&options);

    if let Some(generator) = options.completion {
        let mut cmd = CliOptions::command();
        eprintln!("Generating completion script for {generator}...");
        print_completions(generator, &mut cmd);
        return command_exit_code(0);
    }

    if cli.tui {
        let unsupported = if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            Some("--tui requires terminal input and output")
        } else if std::env::var("TERM").as_deref() == Ok("dumb") {
            Some("--tui requires a terminal that supports full-screen output")
        } else if log::max_level() != log::LevelFilter::Off {
            Some("unset RUST_LOG to use --tui without diagnostic output")
        } else {
            None
        };
        if let Some(message) = unsupported {
            CliOptions::command()
                .error(ErrorKind::ValueValidation, message)
                .exit();
        }
    }

    let client = match reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .cookie_store(true)
        .local_address(local_address)
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            eprintln!("Failed to initialize HTTP client: {error}");
            if let Some(source) = error.source() {
                eprintln!("  {source}");
            }
            return ExitCode::FAILURE;
        }
    };
    let config = RunConfig {
        base_url: cli.server.as_str().trim_end_matches('/').to_string(),
        max_duration: Duration::from_secs(cli.max_duration),
        max_retry_wait: Duration::from_secs(cli.max_retry_wait),
        ..RunConfig::default()
    };
    let cancelled = config.cancelled.clone();
    if let Err(error) = ctrlc::set_handler(move || {
        cancelled.store(true, Ordering::SeqCst);
    }) {
        eprintln!("Failed to install cancellation handler: {error}");
        return ExitCode::FAILURE;
    }
    if cli.tui {
        return match dashboard::run(
            client,
            options,
            config,
            cli.server.host_str().unwrap_or("Unknown host"),
        ) {
            Ok(exit) => ExitCode::from(exit),
            Err(error) => {
                eprintln!("Dashboard error: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if human_output {
        stdout::write(|stdout| writeln!(stdout, "Starting Cloudflare speed test"));
    }
    let report = speed_test_with_config_and_unit(client, options, config, throughput_unit);
    if human_output {
        // Diagnostics are best-effort and do not change the run's exit status.
        let _ = diagnostics::write_human(&report, io::stderr().lock());
    } else {
        for error in &report.errors {
            let payload = error
                .payload_size
                .map_or(String::new(), |bytes| format!(" ({bytes} bytes)"));
            eprintln!("{}{}: {}", error.stage, payload, error.error);
        }
        if let Some(reason) = report.stop_reason {
            eprintln!("Run stopped: {reason:?}");
        }
        if report.exit_code() != 0 {
            eprintln!(
                "Run status: {:?}; completed measurements are retained in the output",
                report.status
            );
        }
    }
    command_exit_code(report.exit_code())
}
