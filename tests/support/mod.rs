use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub headers: Vec<(String, String)>,
    pub delay: Duration,
    pub wait_for_peers: Option<Arc<Barrier>>,
    pub disconnect: bool,
    pub declared_length: Option<usize>,
}

impl Response {
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            body: body.into(),
            headers: vec![],
            delay: Duration::ZERO,
            wait_for_peers: None,
            disconnect: false,
            declared_length: None,
        }
    }

    pub fn normal(path: &str) -> Self {
        match path {
            "/cdn-cgi/trace" => Self::new(200, "ip=127.0.0.1\nloc=CH\ncolo=ZRH\n"),
            "/__down?bytes=0" => Self::new(200, ""),
            _ => Self::new(200, vec![1; 100_000]),
        }
    }
}

pub struct Server {
    pub url: String,
    running: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Server {
    pub fn new(handler: impl Fn(&str) -> Response + Send + 'static) -> Self {
        Self::with_early_response(handler, |_, _| None)
    }

    pub fn with_early_response(
        handler: impl Fn(&str) -> Response + Send + 'static,
        early_response: impl Fn(&str, usize) -> Option<Response> + Send + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let running = Arc::new(AtomicBool::new(true));
        let active = running.clone();
        // Connections are served on their own threads so parallel streams can
        // overlap. The handler stays serialized: fixtures use non-atomic
        // counters and ordered response sequences.
        let handler = Arc::new(Mutex::new(handler));
        let early_response = Arc::new(Mutex::new(early_response));
        let handle = thread::spawn(move || {
            while active.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let handler = handler.clone();
                        let early_response = early_response.clone();
                        let active = active.clone();
                        thread::spawn(move || {
                            let Some((path, early)) = read_request(&mut stream, |path, length| {
                                early_response.lock().unwrap()(path, length)
                            }) else {
                                return;
                            };
                            let responded_early = early.is_some();
                            let response = early.unwrap_or_else(|| handler.lock().unwrap()(&path));
                            if let Some(peers) = response.wait_for_peers {
                                peers.wait();
                            }
                            if response.disconnect {
                                return;
                            }
                            let mut head = format!(
                                "HTTP/1.1 {} Test\r\nContent-Length: {}\r\nConnection: close\r\n",
                                response.status,
                                response.declared_length.unwrap_or(response.body.len())
                            );
                            for (name, value) in response.headers {
                                head.push_str(&format!("{name}: {value}\r\n"));
                            }
                            head.push_str("\r\n");
                            if stream.write_all(head.as_bytes()).is_err() {
                                return;
                            }
                            let start = Instant::now();
                            while start.elapsed() < response.delay && active.load(Ordering::SeqCst)
                            {
                                thread::sleep(Duration::from_millis(5));
                            }
                            let _ = stream.write_all(&response.body);
                            if responded_early {
                                // Give the client time to receive the response before
                                // closing a socket with an unread request body.
                                thread::sleep(Duration::from_millis(250));
                            }
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(error) => panic!("mock accept: {error}"),
                }
            }
        });
        Self {
            url,
            running,
            handle: Some(handle),
        }
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cfspeedtest"));
        command.args(["--server", &self.url]);
        if !args.contains(&"--upload-only") {
            command.arg("--download-only");
        }
        for (flag, value) in [
            ("-n", "1"),
            ("--nr-latency-tests", "0"),
            ("-m", "100k"),
            ("-o", "json"),
        ] {
            if !args.contains(&flag) {
                command.args([flag, value]);
            }
        }
        command.args(args).env("NO_PROXY", "*").env("no_proxy", "*");
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        command
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        self.handle.take().unwrap().join().unwrap();
    }
}

pub fn finish(mut child: Child, timeout: Duration) -> Output {
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > timeout {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!(
                "CLI exceeded {timeout:?}; stderr: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        thread::sleep(Duration::from_millis(5));
    }
    child.wait_with_output().unwrap()
}

fn read_request(
    stream: &mut TcpStream,
    early_response: impl FnOnce(&str, usize) -> Option<Response>,
) -> Option<(String, Option<Response>)> {
    // On macOS, accepted sockets can inherit the listener's nonblocking mode.
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut buf = [0; 4096];
    loop {
        let count = stream.read(&mut buf).ok()?;
        if count == 0 {
            return None;
        }
        bytes.extend_from_slice(&buf[..count]);
        if let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&bytes[..end]).into_owned();
            let length = headers
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .map_or(0, |(_, v)| v.trim().parse::<usize>().unwrap());
            let path = headers.split_whitespace().nth(1)?.to_owned();
            if let Some(response) = early_response(&path, length) {
                return Some((path, Some(response)));
            }
            while bytes.len() < end + 4 + length {
                let count = stream.read(&mut buf).ok()?;
                if count == 0 {
                    return None;
                }
                bytes.extend_from_slice(&buf[..count]);
            }
            return Some((path, None));
        }
    }
}
