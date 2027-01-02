//! Dedicated per-seat non-blocking `PtyWriter` OS thread with bounded priority queues,
//! 4 KiB chunking, pre-write / mid-write cancellation, and priority `Ctrl+C` preemption.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use tokio::sync::oneshot;

/// Chunk size used between cancellation/deadline checks while writing to the PTY master.
pub const PTY_WRITE_CHUNK_BYTES: usize = 4_096;
const MAX_QUEUED_JOBS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteJobKind {
    PriorityCtrlC,
    Human,
    QueryReply,
    AutoText,
    AutoCr,
}

impl WriteJobKind {
    const fn is_auto(self) -> bool {
        matches!(self, Self::AutoText | Self::AutoCr)
    }

    const fn is_high_priority(self) -> bool {
        matches!(self, Self::PriorityCtrlC | Self::Human | Self::QueryReply)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome {
    Completed {
        job_id: u64,
        bytes_written: usize,
    },
    CanceledBeforeWrite {
        job_id: u64,
    },
    TimedOutPartial {
        job_id: u64,
        bytes_written: usize,
        reason: String,
    },
    QueueFull {
        job_id: u64,
    },
    IoError {
        job_id: u64,
        bytes_written: usize,
        error: String,
    },
}

struct WriteJob {
    job_id: u64,
    kind: WriteJobKind,
    bytes: Vec<u8>,
    deadline: Option<Instant>,
    canceled: Arc<AtomicBool>,
    reply_tx: Option<oneshot::Sender<WriteOutcome>>,
}

#[derive(Default)]
struct WriterQueueState {
    high_priority: VecDeque<WriteJob>,
    auto_queue: VecDeque<WriteJob>,
    active_auto_cancel: Option<Arc<AtomicBool>>,
    closed: bool,
}

/// Non-blocking handle held by `SeatActor` to enqueue PTY write jobs without ever blocking Tokio.
#[derive(Clone)]
pub struct PtyWriterHandle {
    state: Arc<(Mutex<WriterQueueState>, Condvar)>,
    next_job_id: Arc<AtomicU64>,
}

pub struct SubmittedJob {
    pub job_id: u64,
    pub accepted: bool,
    pub canceled: Arc<AtomicBool>,
    pub outcome_rx: oneshot::Receiver<WriteOutcome>,
}

impl PtyWriterHandle {
    pub fn spawn(term_id: &str, mut writer: Box<dyn Write + Send>) -> Self {
        let state = Arc::new((Mutex::new(WriterQueueState::default()), Condvar::new()));
        let worker_state = Arc::clone(&state);
        let thread_name = format!("termd-wr-{}", &term_id[..term_id.len().min(12)]);
        let _ = std::thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                writer_thread_loop(worker_state, &mut *writer);
            });
        Self {
            state,
            next_job_id: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Enqueue a write job and return a cancellation flag + async outcome receiver.
    pub fn submit(
        &self,
        kind: WriteJobKind,
        bytes: Vec<u8>,
        deadline: Option<Instant>,
    ) -> SubmittedJob {
        let job_id = self.next_job_id.fetch_add(1, Ordering::Relaxed);
        let canceled = Arc::new(AtomicBool::new(false));
        let (tx, rx) = oneshot::channel();
        let job = WriteJob {
            job_id,
            kind,
            bytes,
            deadline,
            canceled: Arc::clone(&canceled),
            reply_tx: Some(tx),
        };

        let (lock, cv) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        if guard.closed {
            let _ = job.reply_tx.unwrap().send(WriteOutcome::IoError {
                job_id,
                bytes_written: 0,
                error: "pty writer closed".to_string(),
            });
            return SubmittedJob {
                job_id,
                accepted: false,
                canceled,
                outcome_rx: rx,
            };
        }

        if kind == WriteJobKind::PriorityCtrlC {
            // Cancel any active or queued automatic write immediately and jump to front.
            if let Some(ref active_cancel) = guard.active_auto_cancel {
                active_cancel.store(true, Ordering::Release);
            }
            for queued in guard.auto_queue.drain(..) {
                queued.canceled.store(true, Ordering::Release);
                if let Some(rtx) = queued.reply_tx {
                    let _ = rtx.send(WriteOutcome::CanceledBeforeWrite {
                        job_id: queued.job_id,
                    });
                }
            }
            // Keep priority queue strictly bounded without evicting Human/PriorityCtrlC jobs:
            // if saturated, shed an expendable QueryReply first, otherwise reject explicitly so
            // SeatActor triggers foreground SIGINT immediately.
            if guard.high_priority.len() >= MAX_QUEUED_JOBS {
                if let Some(pos) = guard
                    .high_priority
                    .iter()
                    .rposition(|j| j.kind == WriteJobKind::QueryReply)
                    && let Some(dropped) = guard.high_priority.remove(pos)
                {
                    dropped.canceled.store(true, Ordering::Release);
                    if let Some(rtx) = dropped.reply_tx {
                        let _ = rtx.send(WriteOutcome::CanceledBeforeWrite {
                            job_id: dropped.job_id,
                        });
                    }
                } else {
                    if let Some(rtx) = job.reply_tx {
                        let _ = rtx.send(WriteOutcome::QueueFull { job_id });
                    }
                    return SubmittedJob {
                        job_id,
                        accepted: false,
                        canceled,
                        outcome_rx: rx,
                    };
                }
            }
            guard.high_priority.push_front(job);
        } else if kind.is_high_priority() {
            // Never silently evict an older Human or PriorityCtrlC job; reject explicitly on saturation.
            if guard.high_priority.len() >= MAX_QUEUED_JOBS {
                if kind == WriteJobKind::Human
                    && let Some(pos) = guard
                        .high_priority
                        .iter()
                        .rposition(|j| j.kind == WriteJobKind::QueryReply)
                    && let Some(dropped) = guard.high_priority.remove(pos)
                {
                    dropped.canceled.store(true, Ordering::Release);
                    if let Some(rtx) = dropped.reply_tx {
                        let _ = rtx.send(WriteOutcome::CanceledBeforeWrite {
                            job_id: dropped.job_id,
                        });
                    }
                } else {
                    if let Some(rtx) = job.reply_tx {
                        let _ = rtx.send(WriteOutcome::QueueFull { job_id });
                    }
                    return SubmittedJob {
                        job_id,
                        accepted: false,
                        canceled,
                        outcome_rx: rx,
                    };
                }
            }
            guard.high_priority.push_back(job);
        } else {
            if guard.auto_queue.len() >= MAX_QUEUED_JOBS {
                if let Some(rtx) = job.reply_tx {
                    let _ = rtx.send(WriteOutcome::CanceledBeforeWrite { job_id });
                }
                return SubmittedJob {
                    job_id,
                    accepted: false,
                    canceled,
                    outcome_rx: rx,
                };
            }
            guard.auto_queue.push_back(job);
        }
        cv.notify_one();

        SubmittedJob {
            job_id,
            accepted: true,
            canceled,
            outcome_rx: rx,
        }
    }

    /// Cancel all queued automatic jobs and flag any active automatic job for discard.
    pub fn cancel_auto_jobs(&self) {
        let (lock, _cv) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(ref active_cancel) = guard.active_auto_cancel {
            active_cancel.store(true, Ordering::Release);
        }
        for queued in guard.auto_queue.drain(..) {
            queued.canceled.store(true, Ordering::Release);
            if let Some(rtx) = queued.reply_tx {
                let _ = rtx.send(WriteOutcome::CanceledBeforeWrite {
                    job_id: queued.job_id,
                });
            }
        }
    }

    pub fn shutdown(&self) {
        let (lock, cv) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        guard.closed = true;
        if let Some(ref active_cancel) = guard.active_auto_cancel {
            active_cancel.store(true, Ordering::Release);
        }
        let high: Vec<WriteJob> = guard.high_priority.drain(..).collect();
        let auto: Vec<WriteJob> = guard.auto_queue.drain(..).collect();
        for queued in high.into_iter().chain(auto) {
            queued.canceled.store(true, Ordering::Release);
            if let Some(rtx) = queued.reply_tx {
                let _ = rtx.send(WriteOutcome::CanceledBeforeWrite {
                    job_id: queued.job_id,
                });
            }
        }
        cv.notify_all();
    }
}

fn writer_thread_loop(
    state: Arc<(Mutex<WriterQueueState>, Condvar)>,
    writer: &mut (dyn Write + Send),
) {
    let (lock, cv) = &*state;
    loop {
        let job = {
            let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            loop {
                if let Some(job) = guard.high_priority.pop_front() {
                    guard.active_auto_cancel = None;
                    break Some(job);
                }
                if let Some(job) = guard.auto_queue.pop_front() {
                    guard.active_auto_cancel = Some(Arc::clone(&job.canceled));
                    break Some(job);
                }
                if guard.closed {
                    break None;
                }
                guard = cv.wait(guard).unwrap_or_else(|p| p.into_inner());
            }
        };

        let Some(job) = job else {
            break;
        };

        let outcome = execute_job(writer, &job);

        if job.kind.is_auto() {
            let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            guard.active_auto_cancel = None;
        }
        if let Some(rtx) = job.reply_tx {
            let _ = rtx.send(outcome);
        }
    }
}

fn execute_job(writer: &mut (dyn Write + Send), job: &WriteJob) -> WriteOutcome {
    if job.canceled.load(Ordering::Acquire) {
        return WriteOutcome::CanceledBeforeWrite { job_id: job.job_id };
    }
    if job.deadline.is_some_and(|d| Instant::now() >= d) {
        return WriteOutcome::CanceledBeforeWrite { job_id: job.job_id };
    }

    let mut written = 0usize;
    while written < job.bytes.len() {
        // Check cancellation & deadline before every 4 KiB chunk so late-unblocking writes
        // immediately discard all remaining unwritten bytes.
        if job.canceled.load(Ordering::Acquire) {
            return if written == 0 {
                WriteOutcome::CanceledBeforeWrite { job_id: job.job_id }
            } else {
                WriteOutcome::TimedOutPartial {
                    job_id: job.job_id,
                    bytes_written: written,
                    reason: "canceled_after_partial_write".to_string(),
                }
            };
        }
        if job.deadline.is_some_and(|d| Instant::now() >= d) {
            return if written == 0 {
                WriteOutcome::CanceledBeforeWrite { job_id: job.job_id }
            } else {
                WriteOutcome::TimedOutPartial {
                    job_id: job.job_id,
                    bytes_written: written,
                    reason: "write_deadline_exceeded".to_string(),
                }
            };
        }

        let end = (written + PTY_WRITE_CHUNK_BYTES).min(job.bytes.len());
        match writer.write(&job.bytes[written..end]) {
            Ok(0) => {
                return WriteOutcome::IoError {
                    job_id: job.job_id,
                    bytes_written: written,
                    error: "pty write returned 0 bytes".to_string(),
                };
            }
            Ok(n) => {
                written += n;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return WriteOutcome::IoError {
                    job_id: job.job_id,
                    bytes_written: written,
                    error: e.to_string(),
                };
            }
        }
    }

    if let Err(e) = writer.flush() {
        return WriteOutcome::IoError {
            job_id: job.job_id,
            bytes_written: written,
            error: format!("pty flush failed: {e}"),
        };
    }

    // Even if all bytes entered the OS buffer, if canceled/expired while blocked, report
    // TimedOutPartial so SeatActor never treats a late completion as clean.
    if job.canceled.load(Ordering::Acquire) {
        return WriteOutcome::TimedOutPartial {
            job_id: job.job_id,
            bytes_written: written,
            reason: "canceled_during_blocking_write".to_string(),
        };
    }

    WriteOutcome::Completed {
        job_id: job.job_id,
        bytes_written: written,
    }
}
