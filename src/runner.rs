use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default)]
pub struct ProgressSnapshot {
    pub label: String,
    pub detail: String,
    pub fraction: Option<f32>,
}

pub fn is_cancelled(cancel: Option<&Arc<AtomicBool>>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn spawn_drain_thread<R: Read + Send + 'static>(reader: R) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let mut r = reader;
        let _ = r.read_to_end(&mut buf);
        buf
    })
}

fn spawn_line_reader<R: Read + Send + 'static>(reader: R, tx: mpsc::Sender<String>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let buf = BufReader::new(reader);
        for line in buf.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if !trimmed.is_empty() && tx.send(trimmed.to_string()).is_err() {
                break;
            }
        }
    })
}

/// Runs a command to completion without blocking on stdin, guarding against pipe deadlocks,
/// timeouts, and cooperative cancellation.
pub fn run_output(
    cmd: &mut Command,
    cancel: Option<&Arc<AtomicBool>>,
    timeout: Duration,
) -> Result<Output, String> {
    if is_cancelled(cancel) {
        return Err("Cancelled".to_string());
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| format!("Failed to start command: {e}"))?;
    let stdout_handle = child.stdout.take().map(spawn_drain_thread);
    let stderr_handle = child.stderr.take().map(spawn_drain_thread);
    let start = Instant::now();

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if is_cancelled(cancel) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Cancelled".to_string());
                }
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("Timed out after {}s", timeout.as_secs()));
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("Process wait failed: {e}"));
            }
        }
    };

    let stdout = stdout_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    let stderr = stderr_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// Streams stdout and stderr lines incrementally while monitoring timeout and cancellation.
pub fn run_streaming(
    cmd: &mut Command,
    cancel: Option<&Arc<AtomicBool>>,
    timeout: Option<Duration>,
    on_line: &mut dyn FnMut(&str),
) -> Result<(), String> {
    if is_cancelled(cancel) {
        return Err("Cancelled".to_string());
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| format!("Failed to start command: {e}"))?;
    let (tx, rx) = mpsc::channel::<String>();
    let out_reader = child.stdout.take().map(|r| spawn_line_reader(r, tx.clone()));
    let err_reader = child.stderr.take().map(|r| spawn_line_reader(r, tx.clone()));
    drop(tx);

    let mut tail: VecDeque<String> = VecDeque::with_capacity(12);
    let start = Instant::now();

    let status = loop {
        while let Ok(line) = rx.try_recv() {
            if tail.len() == 12 {
                tail.pop_front();
            }
            tail.push_back(line.clone());
            on_line(&line);
        }

        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if is_cancelled(cancel) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Cancelled by user".to_string());
                }
                if let Some(limit) = timeout {
                    if start.elapsed() >= limit {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!("Operation timed out after {}s", limit.as_secs()));
                    }
                }
                thread::sleep(Duration::from_millis(40));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("Failed waiting for command: {e}"));
            }
        }
    };

    if let Some(h) = out_reader {
        let _ = h.join();
    }
    if let Some(h) = err_reader {
        let _ = h.join();
    }
    while let Ok(line) = rx.try_recv() {
        if tail.len() == 12 {
            tail.pop_front();
        }
        tail.push_back(line.clone());
        on_line(&line);
    }

    if status.success() {
        Ok(())
    } else {
        let summary = if tail.is_empty() {
            format!("Command exited with status {}", status)
        } else {
            tail.into_iter().collect::<Vec<_>>().join(" | ")
        };
        Err(summary)
    }
}
