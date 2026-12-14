use cfspeedtest::run::RunConfig;
use cfspeedtest::speedtest::speed_test_with_config;
use cfspeedtest::speedtest::PayloadSize;
use cfspeedtest::OutputFormat;
use cfspeedtest::SpeedTestCLIOptions;

fn main() {
    // define speedtest options
    let options = SpeedTestCLIOptions {
        output_format: OutputFormat::None, // don't write to stdout
        ipv4: None,                        // don't force ipv4 usage
        ipv6: None,                        // don't force ipv6 usage
        verbose: false,
        upload_only: false,
        download_only: false,
        nr_tests: 5,
        nr_latency_tests: 20,
        max_payload_size: PayloadSize::M10,
        disable_dynamic_max_payload_size: false,
        completion: None,
    };

    // speed_test_with_config returns the full report: metadata, latency,
    // throughput samples, errors, and a run status. RunConfig supplies the
    // endpoint, time budgets, and a shared cancellation flag.
    let report = speed_test_with_config(
        reqwest::blocking::Client::new(),
        options,
        RunConfig::default(),
    );
    report
        .measurements
        .iter()
        .for_each(|measurement| println!("{measurement}"));
}
