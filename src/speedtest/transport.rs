//! Keep the CLI's connection pool and cookies across all stages. Library
//! callers retain their own blocking client, including its TLS and proxy setup.
use bytes::Bytes;
use http_body::{Body, Frame, SizeHint};
use reqwest::{blocking, header::HeaderMap, StatusCode};
use std::{
    convert::Infallible,
    io::{self, Read},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};
use tokio::runtime::Runtime;

#[derive(Clone, Copy)]
pub(super) enum Probe {
    Latency,
    Download,
    Upload(usize),
}

pub(super) struct Transfer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub time_to_headers: Duration,
    pub elapsed: Duration,
    pub received: io::Result<u64>,
    pub upload_error: Option<&'static str>,
}

pub(super) trait Transport {
    fn trace(&self, url: &str, timeout: Option<Duration>) -> reqwest::Result<(u16, String)>;
    fn transfer(
        &self,
        url: &str,
        probe: Probe,
        timeout: Option<Duration>,
    ) -> reqwest::Result<Transfer>;
}

impl Transport for blocking::Client {
    fn trace(&self, url: &str, timeout: Option<Duration>) -> reqwest::Result<(u16, String)> {
        let mut request = self.get(url);
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        let response = request.send()?.error_for_status()?;
        Ok((response.status().as_u16(), response.text()?))
    }

    fn transfer(
        &self,
        url: &str,
        probe: Probe,
        timeout: Option<Duration>,
    ) -> reqwest::Result<Transfer> {
        let mut request = match probe {
            Probe::Latency | Probe::Download => self.get(url),
            Probe::Upload(size) => {
                // A sized reader makes send() fail if the HTTP layer drops
                // the stream before consuming it. Bound the last read too.
                let len = size as u64;
                self.post(url)
                    .body(blocking::Body::sized(io::repeat(1).take(len), len))
            }
        }
        .build()?;
        if let Some(timeout) = timeout {
            *request.timeout_mut() = Some(timeout);
        }
        let original = matches!(probe, Probe::Upload(_)).then(|| request.url().clone());
        let start = Instant::now();
        let mut response = self.execute(request)?;
        let time_to_headers = start.elapsed();
        if matches!(probe, Probe::Latency) {
            response.error_for_status_ref()?;
        }
        let received = io::copy(&mut response, &mut io::sink());
        Ok(Transfer {
            elapsed: start.elapsed(),
            time_to_headers,
            status: response.status(),
            headers: std::mem::take(response.headers_mut()),
            received,
            upload_error: original
                .filter(|url| url != response.url())
                .map(|_| "upload was redirected"),
        })
    }
}

// A blocking streamed request can lose an early 429 when its body sender
// disconnects. Drive the CLI request and observe its response independently.
pub(super) struct CliClient {
    pub client: reqwest::Client,
    pub runtime: Runtime,
}

impl Transport for CliClient {
    fn trace(&self, url: &str, timeout: Option<Duration>) -> reqwest::Result<(u16, String)> {
        let mut request = self.client.get(url);
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        self.runtime.block_on(async {
            let response = request.send().await?.error_for_status()?;
            Ok((response.status().as_u16(), response.text().await?))
        })
    }

    fn transfer(
        &self,
        url: &str,
        probe: Probe,
        timeout: Option<Duration>,
    ) -> reqwest::Result<Transfer> {
        let mut complete = None;
        let mut request = match probe {
            Probe::Latency | Probe::Download => self.client.get(url),
            Probe::Upload(size) => {
                let finished = Arc::new(AtomicBool::new(false));
                complete = Some(finished.clone());
                let body = Upload {
                    remaining: size,
                    finished,
                };
                self.client.post(url).body(reqwest::Body::wrap(body))
            }
        };
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        self.runtime.block_on(async {
            let start = Instant::now();
            let mut response = request.send().await?;
            let time_to_headers = start.elapsed();
            let incomplete = complete.is_some_and(|done| !done.load(Ordering::Acquire));
            if matches!(probe, Probe::Latency) {
                response.error_for_status_ref()?;
            }
            let received = drain(&mut response).await;
            Ok(Transfer {
                elapsed: start.elapsed(),
                time_to_headers,
                status: response.status(),
                headers: std::mem::take(response.headers_mut()),
                received,
                upload_error: incomplete.then_some("server responded before the upload finished"),
            })
        })
    }
}

async fn drain(response: &mut reqwest::Response) -> io::Result<u64> {
    let mut received = 0;
    while let Some(chunk) = response.chunk().await.map_err(io::Error::other)? {
        received += chunk.len() as u64;
    }
    Ok(received)
}

// Let HTTP backpressure pace the producer. A single payload-sized buffer
// can be accepted immediately even if the peer only reads the headers.
struct Upload {
    remaining: usize,
    finished: Arc<AtomicBool>,
}

impl Body for Upload {
    type Data = Bytes;
    type Error = Infallible;

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.remaining as u64)
    }

    fn is_end_stream(&self) -> bool {
        self.remaining == 0
    }

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        static CHUNK: [u8; 16 * 1024] = [1; 16 * 1024];
        if self.remaining == 0 {
            return Poll::Ready(None);
        }
        let n = self.remaining.min(CHUNK.len());
        self.remaining -= n;
        if self.remaining == 0 {
            self.finished.store(true, Ordering::Release);
        }
        Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(&CHUNK[..n])))))
    }
}
