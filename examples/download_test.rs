use cfspeedtest::run::RunConfig;
use cfspeedtest::speedtest::speed_test_with_config;
use cfspeedtest::speedtest::PayloadSize;
use cfspeedtest::OutputFormat;
use cfspeedtest::SpeedTestCLIOptions;

fn main() {
    println!("Testing download speed with payloads up to 10MB");

    // A download-only run measures each payload size once. The report keeps
    // one Measurement per completed sample, so failures never masquerade as
    // a slow (zero) speed.
    let options = SpeedTestCLIOptions {
        output_format: OutputFormat::None, // don't write to stdout while running the test
        ipv4: None,                        // don't force ipv4 usage
        ipv6: None,                        // don't force ipv6 usage
        verbose: false,
        upload_only: false,
        download_only: true,
        nr_tests: 1,
        nr_latency_tests: 0,
        max_payload_size: PayloadSize::M10,
        disable_dynamic_max_payload_size: false,
        completion: None,
    };

    let report = speed_test_with_config(
        reqwest::blocking::Client::new(),
        options,
        RunConfig::default(),
    );
    for measurement in &report.measurements {
        println!("download speed in mbit: {}", measurement.mbit);
    }
}
