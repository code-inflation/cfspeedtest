//! One set of blocking workers for all throughput samples in a run.
use super::{
    test_download_request, test_upload_request_with_body, Client, OutputFormat, SampleOutcome,
};
use bytes::Bytes;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{mpsc, Arc, Barrier};
use std::thread::{Builder, Scope};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(super) enum Payload {
    Download(usize),
    Upload(Bytes),
}

impl Payload {
    fn transfer(self, client: &Client, base_url: &str, timeout: Duration) -> SampleOutcome {
        match self {
            Self::Download(size) => {
                test_download_request(client, size, OutputFormat::None, base_url, Some(timeout))
            }
            Self::Upload(body) => test_upload_request_with_body(
                client,
                body.len(),
                OutputFormat::None,
                base_url,
                Some(timeout),
                body.into(),
            ),
        }
    }
}

struct Worker {
    request: mpsc::Sender<(Payload, Duration)>,
    result: mpsc::Receiver<SampleOutcome>,
}

impl Worker {
    fn spawn<'scope>(
        scope: &'scope Scope<'scope, '_>,
        gate: Arc<Barrier>,
        transfer: impl Fn(Payload, Duration) -> SampleOutcome + Send + 'scope,
    ) -> io::Result<Self> {
        let (request, requests) = mpsc::channel();
        let (results, result) = mpsc::channel();
        Builder::new().spawn_scoped(scope, move || {
            while let Ok((payload, timeout)) = requests.recv() {
                gate.wait(); // ready
                gate.wait(); // start

                // Keep the worker available for later payloads even when
                // a library caller's HTTP callback panics.
                let outcome = catch_unwind(AssertUnwindSafe(|| transfer(payload, timeout)))
                    .unwrap_or_else(|_| SampleOutcome::Failed {
                        duration: Duration::ZERO,
                        status_code: None,
                        reason: "stream thread panicked".into(),
                    });
                if results.send(outcome).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self { request, result })
    }
}

pub(super) struct TransferWorkers {
    workers: Vec<Worker>,
    gate: Arc<Barrier>,
}

impl TransferWorkers {
    pub(super) fn new<'scope>(
        scope: &'scope Scope<'scope, '_>,
        count: u32,
        client: &'scope Client,
        base_url: &'scope str,
    ) -> io::Result<Self> {
        Self::start(count, |gate| {
            Worker::spawn(scope, gate, move |payload, timeout| {
                payload.transfer(client, base_url, timeout)
            })
        })
    }

    fn start(
        count: u32,
        mut spawn: impl FnMut(Arc<Barrier>) -> io::Result<Worker>,
    ) -> io::Result<Self> {
        let gate = Arc::new(Barrier::new(count as usize + 1));
        // No worker enters the barrier until every spawn has succeeded.
        // On setup failure (or normal shutdown), dropping the senders
        // releases all waiting workers before the scope joins them.
        let workers = (0..count)
            .map(|_| spawn(gate.clone()))
            .collect::<io::Result<_>>()?;
        Ok(Self { workers, gate })
    }

    pub(super) fn run(
        &self,
        payload: &Payload,
        timeout: Duration,
    ) -> (Instant, Vec<SampleOutcome>) {
        for worker in &self.workers {
            worker
                .request
                .send((payload.clone(), timeout))
                .expect("worker lives until requests close");
        }
        // The first rendezvous excludes thread startup and job dispatch.
        // The second releases all streams against the same start time.
        self.gate.wait();
        let start = Instant::now();
        self.gate.wait();
        let outcomes = self
            .workers
            .iter()
            .map(|worker| worker.result.recv().expect("one result per stream"))
            .collect();
        (start, outcomes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn partial_startup_failure_releases_waiting_workers() {
        thread::scope(|scope| {
            let mut started = 0;
            let result = TransferWorkers::start(3, |gate| {
                if started == 2 {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                started += 1;
                Worker::spawn(scope, gate, |_, _| panic!("unexpected transfer"))
            });
            assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::WouldBlock));
            // Leaving the scope joins both workers without a third arrival.
        });
    }

    #[test]
    fn a_panicked_transfer_does_not_strand_the_next_batch() {
        thread::scope(|scope| {
            let workers = TransferWorkers::start(2, |gate| {
                Worker::spawn(scope, gate, |payload, _| {
                    if matches!(payload, Payload::Download(1)) {
                        panic!("simulated request panic");
                    }
                    SampleOutcome::Success {
                        mbits: 1.0,
                        duration: Duration::from_millis(1),
                        status_code: reqwest::StatusCode::OK,
                        finished_at: Instant::now(),
                    }
                })
            })
            .unwrap();
            let (_, failed) = workers.run(&Payload::Download(1), Duration::from_secs(1));
            assert!(failed
                .iter()
                .all(|r| matches!(r, SampleOutcome::Failed { .. })));
            let (start, next) = workers.run(&Payload::Download(2), Duration::from_secs(1));
            assert_eq!(next.len(), 2);
            assert!(next.iter().all(
                |r| matches!(r, SampleOutcome::Success { finished_at, .. } if *finished_at >= start)
            ));
        });
    }
}
