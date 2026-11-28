#![cfg(any(target_os = "linux", target_os = "macos"))]

mod support;

use nix::pty::{openpty, Winsize};
use std::cell::Cell;
use std::fs::File;
use std::io::{self, Read};
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use support::{finish, Response, Server};

fn terminal_output(mut command: Command, log_filter: Option<&str>) -> Vec<(Instant, Vec<u8>)> {
    let pty = openpty(
        &Winsize {
            ws_row: 30,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        },
        None,
    )
    .unwrap();
    let slave = File::from(pty.slave);
    command
        .stdout(slave.try_clone().unwrap())
        .stderr(slave)
        .env("TERM", "xterm")
        .env("RUST_LOG_STYLE", "never");
    if let Some(filter) = log_filter {
        command.env("RUST_LOG", filter);
    } else {
        command.env_remove("RUST_LOG");
    }
    let child = command.spawn().unwrap();
    drop(command); // Close the parent's copies of the slave before reading to EOF.
    let reader = thread::spawn(move || {
        let mut master = File::from(pty.master);
        let mut chunks = Vec::new();
        let mut buf = [0; 4096];
        loop {
            match master.read(&mut buf) {
                Ok(0) => break, // macOS PTY EOF
                Ok(size) => chunks.push((Instant::now(), buf[..size].to_vec())),
                Err(err) if err.raw_os_error() == Some(nix::libc::EIO) => break, // Linux PTY EOF
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => panic!("PTY read failed: {err}"),
            }
        }
        chunks
    });
    let output = finish(child, Duration::from_secs(8));
    let chunks = reader.join().unwrap();
    assert!(
        output.status.success(),
        "{}: {:?}",
        output.status,
        text(&chunks)
    );
    chunks
}

fn text(chunks: &[(Instant, Vec<u8>)]) -> String {
    String::from_utf8(
        chunks
            .iter()
            .flat_map(|(_, bytes)| bytes)
            .copied()
            .collect(),
    )
    .unwrap()
}

#[test]
fn shows_retry_during_backoff_without_counting_it_as_a_sample() {
    let (events, event_times) = mpsc::channel();
    let attempts = Cell::new(0);
    let server = Server::new(move |path| {
        if path == "/__down?bytes=100000" {
            attempts.set(attempts.get() + 1);
            match attempts.get() {
                15 => {
                    events.send(Instant::now()).unwrap();
                    let mut response = Response::new(429, "");
                    response.headers.push(("Retry-After".into(), "2".into()));
                    return response;
                }
                16 => events.send(Instant::now()).unwrap(),
                _ => {}
            }
        }
        Response::normal(path)
    });
    let chunks = terminal_output(server.command(&["-o", "stdout", "-n", "15"]), None);
    let waiting = event_times.try_recv().unwrap();
    let resumed = event_times.try_recv().unwrap();
    assert!(resumed - waiting >= Duration::from_secs(2));
    let at_resume = chunks.partition_point(|(when, _)| *when < resumed);
    let before_resume = text(&chunks[..at_resume]);
    let notice = before_resume
        .find("HTTP 429; retrying in 2s")
        .unwrap_or_else(|| panic!("Retry notice not drawn during the wait: {before_resume:?}"));
    let (_, row) = before_resume[..notice]
        .rsplit_once("Download   100 KB  [")
        .unwrap();
    assert!(
        row.split_once(']').unwrap().1.split_whitespace().next() == Some("14/15"),
        "{row:?}"
    );

    let transcript = text(&chunks);
    let completed_row = "Download   100 KB  |";
    assert_eq!(
        transcript.matches(completed_row).count(),
        1,
        "{transcript:?}"
    );
    let (before_row, after_row) = transcript.split_once(completed_row).unwrap();
    let (_, last_draw) = before_row.rsplit_once("Download   100 KB  [").unwrap();
    assert!(
        last_draw.contains("\x1b[2K"),
        "Live row was not cleared: {last_draw:?}"
    );
    assert!(
        after_row.lines().next().unwrap().ends_with("15/15"),
        "{after_row:?}"
    );
    assert!(!after_row.contains('\x1b'), "{after_row:?}");
}

#[test]
fn keeps_dependency_logs_and_disables_terminal_redraws() {
    // The fixture closes each connection, so reqwest logs during each request.
    let server = Server::new(Response::normal);
    let command = server.command(&["-o", "stdout", "-n", "3", "--nr-latency-tests", "2"]);
    let transcript = text(&terminal_output(command, Some("reqwest=debug")));
    assert_eq!(
        transcript.matches("starting new connection").count(),
        6,
        "{transcript:?}"
    );
    assert!(!transcript.contains('\x1b'), "{transcript:?}");
    assert!(transcript.contains("Summary Statistics"), "{transcript:?}");
    assert!(!transcript.contains("Last sample:"), "{transcript:?}");
}
