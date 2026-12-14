#![cfg(any(target_os = "linux", target_os = "macos"))]

mod support;

use nix::pty::{openpty, Winsize};
use nix::sys::termios::{tcgetattr, tcsetattr, LocalFlags, SetArg, SpecialCharacterIndices};
use std::cell::Cell;
use std::fs::File;
use std::io::{self, Read, Write};
use std::num::NonZeroU16;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitStatus};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    mpsc, Arc,
};
use std::thread;
use std::time::{Duration, Instant};
use support::{finish, Response, Server};

const ROWS: u16 = 30;
const COLUMNS: u16 = 100;
type TerminalChunks = Vec<(Instant, Vec<u8>)>;

/// Whether [`capture_terminal`] compares terminal modes before and after the
/// child exits.
///
/// [`ModeCheck::Verify`] is only sound when the child never became a session
/// leader: macOS revokes the controlling terminal when the session leader
/// exits, and a post-exit `tcgetattr` on the slave then fails with `ENOTTY`
/// regardless of who still holds the master side. Only the dashboard changes
/// terminal modes (raw mode for key input), so only its tests opt in.
#[derive(Clone, Copy, PartialEq)]
enum ModeCheck {
    Skip,
    Verify,
}

fn capture_terminal(
    mut command: Command,
    log_filter: Option<&str>,
    controlling_terminal: bool,
    mode_check: ModeCheck,
    mut on_output: impl FnMut(&mut File, &[u8]) + Send + 'static,
) -> (ExitStatus, TerminalChunks) {
    let pty = openpty(
        &Winsize {
            ws_row: ROWS,
            ws_col: COLUMNS,
            ws_xpixel: 0,
            ws_ypixel: 0,
        },
        None,
    )
    .unwrap();
    let slave = File::from(pty.slave);
    if controlling_terminal {
        let mut settings = tcgetattr(&slave).unwrap();
        settings
            .local_flags
            .insert(LocalFlags::ECHO | LocalFlags::ECHOCTL | LocalFlags::ISIG);
        settings.control_chars[SpecialCharacterIndices::VINTR as usize] = 3;
        tcsetattr(&slave, SetArg::TCSANOW, &settings).unwrap();
        // Give the child a controlling terminal so the PTY generates SIGINT and
        // echoes ^C, just as it would when typing Ctrl+C in a shell.
        unsafe {
            command.pre_exec(|| {
                use nix::libc::{ioctl, setsid, STDIN_FILENO, TIOCSCTTY};
                if setsid() == -1 || ioctl(STDIN_FILENO, TIOCSCTTY as _, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let initial_mode = tcgetattr(&slave).unwrap();
    command
        .stdin(slave.try_clone().unwrap())
        .stdout(slave.try_clone().unwrap())
        .stderr(slave.try_clone().unwrap())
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
                Ok(size) => {
                    let bytes = &buf[..size];
                    chunks.push((Instant::now(), bytes.to_vec()));
                    on_output(&mut master, bytes);
                }
                Err(err) if err.raw_os_error() == Some(nix::libc::EIO) => break, // Linux PTY EOF
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => panic!("PTY read failed: {err}"),
            }
        }
        chunks
    });
    let output = finish(child, Duration::from_secs(8));
    if mode_check == ModeCheck::Verify {
        let final_mode = tcgetattr(&slave).unwrap();
        // Compare the mode flags rather than unused/padded termios fields.
        assert_eq!(final_mode.input_flags, initial_mode.input_flags);
        assert_eq!(final_mode.output_flags, initial_mode.output_flags);
        assert_eq!(final_mode.control_flags, initial_mode.control_flags);
        assert_eq!(final_mode.local_flags, initial_mode.local_flags);
    }
    drop(slave);
    (output.status, reader.join().unwrap())
}

fn terminal_output(command: Command, log_filter: Option<&str>) -> TerminalChunks {
    let (status, chunks) = capture_terminal(command, log_filter, false, ModeCheck::Skip, |_, _| {});
    assert!(status.success(), "{status}: {:?}", text(&chunks));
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
    assert!(
        transcript.contains("Speed test results (Mbit/s)"),
        "{transcript:?}"
    );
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
fn ctrl_c_replaces_the_live_row_with_one_partial_result() {
    let attempts = Cell::new(0);
    let server = Server::new(move |path| {
        if path == "/__down?bytes=100000" {
            attempts.set(attempts.get() + 1);
            if attempts.get() > 1 {
                let mut response = Response::new(429, "");
                response.headers.push(("Retry-After".into(), "10".into()));
                return response;
            }
        }
        Response::normal(path)
    });
    // Cancel with a live two-line display and one successful sample. The retry
    // wait keeps the display still until the terminal receives the keypress.
    let (status, chunks) = capture_terminal(
        server.command(&["-o", "stdout", "-n", "3"]),
        None,
        true,
        ModeCheck::Skip,
        send_keys_on_output(&[("HTTP 429; retrying in 10s", b"\x03")]),
    );
    let transcript = text(&chunks);
    assert_eq!(status.code(), Some(130), "{transcript:?}");
    let (before, after) = transcript
        .split_once("^C")
        .unwrap_or_else(|| panic!("No Ctrl+C echo: {transcript:?}"));
    let mut terminal = vt100::Parser::new(
        NonZeroU16::new(ROWS).unwrap(),
        NonZeroU16::new(COLUMNS).unwrap(),
        0,
    );
    terminal.process(before.as_bytes());
    assert!(terminal
        .screen()
        .contents()
        .contains("Download   100 KB  ["));
    terminal.process(b"^C");
    terminal.process(after.as_bytes());

    let screen = terminal
        .screen()
        .rows(0, COLUMNS)
        .collect::<Vec<_>>()
        .join("\n");
    let rows: Vec<_> = screen
        .lines()
        .filter(|line| line.starts_with("Download   100 KB"))
        .collect();
    assert_eq!(rows.len(), 1, "Final screen:\n{screen}");
    assert!(rows[0].starts_with("Download   100 KB  |"), "{screen}");
    assert!(rows[0].ends_with("1/3"), "{screen}");
    assert!(screen.contains("Run stopped: Cancelled"), "{screen}");
}

#[test]
fn shows_bytes_in_live_status_and_results_table() {
    let server = Server::new(|path| {
        let mut response = Response::normal(path);
        if path == "/__down?bytes=100000" {
            // Allow successive progress draws to show the preceding sample.
            response.delay = Duration::from_millis(150);
        }
        response
    });
    let command = server.command(&["-o", "stdout", "-n", "3", "--bytes"]);
    let transcript = text(&terminal_output(command, None));
    assert!(
        transcript.contains("Speed test results (MB/s)"),
        "{transcript:?}"
    );
    assert!(
        transcript
            .lines()
            .any(|line| line.contains("Last sample:") && line.contains("MB/s in")),
        "{transcript:?}"
    );
    assert!(
        transcript.contains("Download   100 KB  |"),
        "{transcript:?}"
    );
    assert!(!transcript.contains("Mbit/s"), "{transcript:?}");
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

fn send_keys_on_output(script: &'static [(&str, &[u8])]) -> impl FnMut(&mut File, &[u8]) {
    let mut script = script.iter();
    let mut next = script.next();
    let mut received = Vec::new();
    move |terminal, bytes| {
        let Some((marker, keys)) = next else {
            return;
        };
        received.extend_from_slice(bytes);
        if received
            .windows(marker.len())
            .any(|slice| slice == marker.as_bytes())
        {
            terminal.write_all(keys).unwrap();
            received.clear();
            next = script.next();
        }
    }
}

#[test]
fn dashboard_can_change_views_rerun_and_restore_the_terminal() {
    let requests = Arc::new(AtomicUsize::new(0));
    let observed = requests.clone();
    let server = Server::new(move |path| {
        let mut response = Response::normal(path);
        if path == "/__down?bytes=100000" {
            observed.fetch_add(1, Ordering::Relaxed);
            response.delay = Duration::from_millis(120);
        }
        response
    });
    let (status, chunks) = capture_terminal(
        // The shared fixture normally supplies an explicit output format, which
        // conflicts with --tui. Build this command without that default.
        dashboard_command(&server),
        None,
        false,
        ModeCheck::Verify,
        send_keys_on_output(&[
            ("COMPLETE", b"\t"),
            ("Sample distributions", b"r"),
            ("COMPLETE", b"q"),
        ]),
    );
    assert_eq!(status.code(), Some(0));
    assert_eq!(requests.load(Ordering::Relaxed), 2);
    let transcript = text(&chunks);
    assert!(transcript.starts_with("\x1b[?1049h"), "{transcript:?}");
    assert!(
        transcript.ends_with("\x1b[?1049l\x1b[?25h"),
        "{transcript:?}"
    );
    assert!(!transcript.contains("Summary Statistics"));
}

#[test]
fn dashboard_cancels_during_backoff_and_restores_the_terminal() {
    let requests = Arc::new(AtomicUsize::new(0));
    let observed = requests.clone();
    let server = Server::new(move |path| {
        if path == "/__down?bytes=100000" {
            observed.fetch_add(1, Ordering::Relaxed);
            let mut response = Response::new(429, "");
            response.headers.push(("Retry-After".into(), "5".into()));
            response
        } else {
            Response::normal(path)
        }
    });
    let (status, chunks) = capture_terminal(
        dashboard_command(&server),
        None,
        false,
        ModeCheck::Verify,
        send_keys_on_output(&[("Retrying in", b"\x03")]),
    );
    assert_eq!(status.code(), Some(130));
    assert_eq!(requests.load(Ordering::Relaxed), 1);
    let transcript = text(&chunks);
    assert!(transcript.contains("HTTP 429"), "{transcript:?}");
    assert!(
        transcript.ends_with("\x1b[?1049l\x1b[?25h"),
        "{transcript:?}"
    );
}

fn dashboard_command(server: &Server) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cfspeedtest"));
    command.args([
        "--server",
        &server.url,
        "--tui",
        "--download-only",
        "-m",
        "100k",
        "-n",
        "1",
        "--nr-latency-tests",
        "0",
    ]);
    command.env("NO_PROXY", "*").env("no_proxy", "*");
    command
}
