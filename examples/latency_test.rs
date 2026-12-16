use cfspeedtest::run::RunConfig;
use cfspeedtest::speedtest::run_latency_report;
use cfspeedtest::OutputFormat;

fn main() {
    println!("Testing latency");

    // run_latency_report distinguishes disabled, complete, partial, and failed
    // latency runs; avg/min/max are None when there are no valid samples.
    let report = run_latency_report(
        &reqwest::blocking::Client::new(),
        25,
        OutputFormat::None, // don't write to stdout while running the test
        RunConfig::default(),
    );

    match report.avg_latency_ms {
        Some(avg_latency) => println!("average latency in ms: {avg_latency}"),
        None => println!("no valid latency samples"),
    }

    println!("all latency test results");
    for latency_result in &report.latency_measurements {
        println!("latency in ms: {latency_result}");
    }
}
