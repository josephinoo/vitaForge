//! Event-driven Background Engine for VitaForge.
//!
//! Inspired by Zephyr RTOS Workqueues (single shared worker, bounded priority queue,
//! kernel event-flag sleep/wake) and Embassy (cooperative chunked execution,
//! zero-polling wakeup, predictable memory usage).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(not(target_os = "vita"))]
use std::sync::Condvar;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Default bounded capacity of the workqueue.
pub const DEFAULT_QUEUE_CAPACITY: usize = 32;

/// Default worker stack size (512 KiB — half the previous 1 MiB per-install stack,
/// reused across all background jobs).
const WORKER_STACK_SIZE: usize = 512 * 1024;

/// Default UI progress throttle interval (4 updates/sec).
pub const DEFAULT_PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

/// Unique identifier for a submitted background job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(pub u64);

/// Explicit scheduling priority (higher priority runs first).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum JobPriority {
    Low = 0,
    Normal = 1,
    High = 2,
}

/// Strongly typed background job categories supported by VitaForge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Download,
    Install,
    Extract,
    Verify,
    Md5,
    CatalogUpdate,
    CacheMaintenance,
    Metadata,
}

/// Explicit job lifecycle states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState {
    Queued,
    Running,
    Paused,
    Cancelling,
    Cancelled,
    Completed,
    Failed,
}

impl JobState {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Cancelled | Self::Completed | Self::Failed)
    }
}

/// Exponential backoff retry policy for transient failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub base_delay: Duration,
    pub max_delay: Duration,
}

impl RetryPolicy {
    pub const NONE: Self = Self {
        max_attempts: 1,
        base_delay: Duration::ZERO,
        max_delay: Duration::ZERO,
    };

    pub const NETWORK: Self = Self {
        max_attempts: 4,
        base_delay: Duration::from_millis(500),
        max_delay: Duration::from_secs(15),
    };

    /// Computes exponential backoff delay for a 1-based retry attempt.
    pub fn delay_for(&self, attempt: u32) -> Duration {
        if attempt == 0 || self.base_delay.is_zero() {
            return Duration::ZERO;
        }
        let shift = (attempt - 1).min(10);
        let mult = 1u32 << shift;
        self.base_delay.saturating_mul(mult).min(self.max_delay)
    }
}

/// Snapshot of a job's observable metadata (no heavy clones).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobSnapshot {
    pub id: JobId,
    pub kind: JobKind,
    pub priority: JobPriority,
    pub state: JobState,
    pub attempt: u32,
    pub error: Option<String>,
}

/// Errors returned by the Background Engine scheduler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineError {
    QueueFull,
    DuplicateJob,
    ShuttingDown,
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::QueueFull => write!(f, "background job queue is full"),
            Self::DuplicateJob => write!(f, "equivalent background job is already queued or running"),
            Self::ShuttingDown => write!(f, "background engine is shutting down"),
        }
    }
}

impl std::error::Error for EngineError {}

/// Event-driven cancellation token (zero polling).
#[derive(Clone, Debug)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
    notify: Arc<tokio::sync::Notify>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
            notify: Arc::new(tokio::sync::Notify::new()),
        }
    }

    pub fn from_flag(flag: Arc<AtomicBool>) -> Self {
        Self {
            flag,
            notify: Arc::new(tokio::sync::Notify::new()),
        }
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }

    pub fn flag(&self) -> &Arc<AtomicBool> {
        &self.flag
    }

    /// Asynchronously waits until cancellation is requested without polling.
    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let notified = self.notify.notified();
        tokio::pin!(notified);
        // Register the waiter before re-checking so a concurrent cancel() cannot be missed.
        notified.as_mut().enable();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

/// Throttles UI progress notifications to avoid excessive redraws.
pub struct ProgressThrottle {
    interval: Duration,
    last_emit: Option<Instant>,
}

impl ProgressThrottle {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            last_emit: None,
        }
    }

    /// Returns `true` if enough time has elapsed since the last emission (or if forced).
    pub fn should_emit(&mut self, force: bool) -> bool {
        let now = Instant::now();
        if force || self.last_emit.is_none_or(|t| now.duration_since(t) >= self.interval) {
            self.last_emit = Some(now);
            true
        } else {
            false
        }
    }
}

impl Default for ProgressThrottle {
    fn default() -> Self {
        Self::new(DEFAULT_PROGRESS_INTERVAL)
    }
}

// ---------------------------------------------------------------------------
// Platform-specific event-driven wakeup primitive
// ---------------------------------------------------------------------------

#[cfg(target_os = "vita")]
struct EventSignal {
    evid: vitasdk_sys::SceUID,
}

#[cfg(target_os = "vita")]
impl EventSignal {
    const BIT_WAKE: u32 = 1 << 0;

    fn new() -> Self {
        let name = b"vf_bg_evf\0";
        // SAFETY: `name` ends in a nul and outlives the call; no options are passed.
        let evid = unsafe {
            vitasdk_sys::sceKernelCreateEventFlag(
                name.as_ptr().cast(),
                0,
                0,
                std::ptr::null_mut(),
            )
        };
        assert!(evid >= 0, "sceKernelCreateEventFlag failed: {evid:#x}");
        Self { evid }
    }

    fn wake(&self) {
        // SAFETY: `evid` is the event flag this struct created; it lives until Drop.
        unsafe {
            let _ = vitasdk_sys::sceKernelSetEventFlag(self.evid, Self::BIT_WAKE);
        }
    }

    fn wait(&self) {
        let mut out_bits: u32 = 0;
        let mode = vitasdk_sys::SCE_EVENT_WAITOR | vitasdk_sys::SCE_EVENT_WAITCLEAR_PAT;
        // SAFETY: `evid` is ours, `out_bits` is live for the call, and a null timeout means wait forever.
        unsafe {
            let _ = vitasdk_sys::sceKernelWaitEventFlag(
                self.evid,
                Self::BIT_WAKE,
                mode,
                &mut out_bits,
                std::ptr::null_mut(),
            );
        }
    }
}

#[cfg(target_os = "vita")]
impl Drop for EventSignal {
    fn drop(&mut self) {
        // SAFETY: `evid` is ours and nothing can wait on it once the last owner drops.
        unsafe {
            let _ = vitasdk_sys::sceKernelDeleteEventFlag(self.evid);
        }
    }
}

#[cfg(not(target_os = "vita"))]
struct EventSignal {
    signaled: Mutex<bool>,
    cv: Condvar,
}

#[cfg(not(target_os = "vita"))]
impl EventSignal {
    fn new() -> Self {
        Self {
            signaled: Mutex::new(false),
            cv: Condvar::new(),
        }
    }

    fn wake(&self) {
        let mut flag = self.signaled.lock().unwrap_or_else(|e| e.into_inner());
        *flag = true;
        self.cv.notify_one();
    }

    fn wait(&self) {
        let mut flag = self.signaled.lock().unwrap_or_else(|e| e.into_inner());
        while !*flag {
            flag = self.cv.wait(flag).unwrap_or_else(|e| e.into_inner());
        }
        *flag = false;
    }
}

// ---------------------------------------------------------------------------
// Internal workqueue & worker
// ---------------------------------------------------------------------------

type WorkFn = Box<dyn FnOnce(&tokio::runtime::Runtime, &CancelToken) -> Result<(), String> + Send + 'static>;

struct QueuedJob {
    id: JobId,
    kind: JobKind,
    priority: JobPriority,
    dedup_key: Option<String>,
    cancel: CancelToken,
    work: WorkFn,
}

struct SharedState {
    capacity: usize,
    shutting_down: bool,
    queue: VecDeque<QueuedJob>,
    active: Option<(JobId, Option<String>, CancelToken)>,
    history: VecDeque<JobSnapshot>,
}

const MAX_HISTORY: usize = 32;

impl SharedState {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            shutting_down: false,
            queue: VecDeque::with_capacity(capacity),
            active: None,
            history: VecDeque::with_capacity(MAX_HISTORY),
        }
    }

    fn has_dedup_key(&self, key: &str) -> bool {
        if let Some((_, Some(active_key), _)) = &self.active {
            if active_key == key {
                return true;
            }
        }
        self.queue
            .iter()
            .any(|j| j.dedup_key.as_deref() == Some(key))
    }

    fn pop_highest_priority(&mut self) -> Option<QueuedJob> {
        let (idx, _) = self
            .queue
            .iter()
            .enumerate()
            .max_by_key(|(i, job)| (job.priority, std::cmp::Reverse(*i)))?;
        self.queue.remove(idx)
    }

    fn record_history(&mut self, snap: JobSnapshot) {
        if self.history.len() == MAX_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(snap);
    }

    fn update_state(&mut self, id: JobId, state: JobState, error: Option<String>) {
        if let Some(entry) = self.history.iter_mut().rev().find(|s| s.id == id) {
            entry.state = state;
            if error.is_some() {
                entry.error = error;
            }
        }
    }
}

/// Shared, event-driven Background Engine with a single reusable worker thread.
pub struct BackgroundEngine {
    next_id: AtomicU64,
    state: Arc<Mutex<SharedState>>,
    signal: Arc<EventSignal>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl BackgroundEngine {
    /// Creates a new Background Engine with a bounded queue capacity and starts its
    /// single reusable worker thread.
    pub fn new(capacity: usize) -> Self {
        let state = Arc::new(Mutex::new(SharedState::new(capacity.max(1))));
        let signal = Arc::new(EventSignal::new());
        let state_bg = Arc::clone(&state);
        let signal_bg = Arc::clone(&signal);

        let handle = std::thread::Builder::new()
            .name("bg-engine".into())
            .stack_size(WORKER_STACK_SIZE)
            .spawn(move || {
                crate::install::log_file(&format!(
                    "bg_engine: worker started (cap={}, stack={}KiB)",
                    capacity.max(1),
                    WORKER_STACK_SIZE / 1024
                ));
                worker_loop(state_bg, signal_bg);
                crate::install::log_file("bg_engine: worker stopped");
            })
            .expect("failed to spawn bg-engine worker thread");

        Self {
            next_id: AtomicU64::new(1),
            state,
            signal,
            worker: Mutex::new(Some(handle)),
        }
    }

    /// Submits a job to the bounded priority workqueue.
    pub fn submit<F>(
        &self,
        kind: JobKind,
        priority: JobPriority,
        dedup_key: Option<String>,
        cancel: CancelToken,
        work: F,
    ) -> Result<JobId, EngineError>
    where
        F: FnOnce(&tokio::runtime::Runtime, &CancelToken) -> Result<(), String> + Send + 'static,
    {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutting_down {
            return Err(EngineError::ShuttingDown);
        }
        if let Some(ref key) = dedup_key {
            if st.has_dedup_key(key) {
                return Err(EngineError::DuplicateJob);
            }
        }
        if st.queue.len() >= st.capacity {
            crate::install::log_file(&format!(
                "bg_engine: queue full (cap={}), rejected {:?}",
                st.capacity, kind
            ));
            return Err(EngineError::QueueFull);
        }

        let id = JobId(self.next_id.fetch_add(1, Ordering::Relaxed));
        st.record_history(JobSnapshot {
            id,
            kind,
            priority,
            state: JobState::Queued,
            attempt: 1,
            error: None,
        });
        st.queue.push_back(QueuedJob {
            id,
            kind,
            priority,
            dedup_key,
            cancel,
            work: Box::new(work),
        });
        drop(st);
        self.signal.wake();
        Ok(id)
    }

    /// Requests cancellation of a queued or currently running job.
    pub fn cancel(&self, id: JobId) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = st.queue.iter().position(|j| j.id == id) {
            if let Some(job) = st.queue.remove(pos) {
                job.cancel.cancel();
                st.update_state(id, JobState::Cancelled, None);
                return true;
            }
        }
        if let Some((active_id, _, ref token)) = st.active {
            if active_id == id {
                token.cancel();
                st.update_state(id, JobState::Cancelling, None);
                return true;
            }
        }
        false
    }

    /// Returns the latest known snapshot for a job, if still in the bounded history ring.
    pub fn snapshot(&self, id: JobId) -> Option<JobSnapshot> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.history.iter().rev().find(|s| s.id == id).cloned()
    }

    /// Returns the number of jobs currently waiting in the queue.
    pub fn queued_len(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .queue
            .len()
    }

    /// Signals the worker to drain and exit cleanly.
    pub fn shutdown(&self) {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.shutting_down = true;
            while let Some(job) = st.queue.pop_front() {
                job.cancel.cancel();
                st.update_state(job.id, JobState::Cancelled, None);
            }
            if let Some((_, _, ref token)) = st.active {
                token.cancel();
            }
        }
        self.signal.wake();
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

impl Drop for BackgroundEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker_loop(state: Arc<Mutex<SharedState>>, signal: Arc<EventSignal>) {
    crate::lower_background_priority();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(2)
        .thread_stack_size(256 * 1024)
        .on_thread_start(crate::lower_background_priority)
        .build()
        .expect("failed to build bg-engine current_thread runtime");

    loop {
        let next_job = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            if st.shutting_down {
                break;
            }
            if let Some(job) = st.pop_highest_priority() {
                if job.cancel.is_cancelled() {
                    st.update_state(job.id, JobState::Cancelled, None);
                    continue;
                }
                st.active = Some((job.id, job.dedup_key.clone(), job.cancel.clone()));
                st.update_state(job.id, JobState::Running, None);
                Some(job)
            } else {
                None
            }
        };

        let Some(job) = next_job else {
            // Sleep on kernel event flag / condvar until new work or shutdown arrives.
            signal.wait();
            continue;
        };

        let log_job = job.kind != JobKind::Metadata;
        if log_job {
            crate::install::log_file(&format!(
                "bg_engine: start job #{} ({:?}, {:?})",
                job.id.0, job.kind, job.priority
            ));
        }

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            (job.work)(&rt, &job.cancel)
        }));

        let (final_state, error) = match outcome {
            Ok(Ok(())) if job.cancel.is_cancelled() => (JobState::Cancelled, None),
            Ok(Ok(())) => (JobState::Completed, None),
            Ok(Err(_)) if job.cancel.is_cancelled() => (JobState::Cancelled, None),
            Ok(Err(msg)) => (JobState::Failed, Some(msg)),
            Err(_) => (JobState::Failed, Some("background job panicked".to_owned())),
        };

        if log_job || final_state == JobState::Failed {
            crate::install::log_file(&format!(
                "bg_engine: finish job #{} ({:?}) -> {:?}{}",
                job.id.0,
                job.kind,
                final_state,
                error.as_deref().map(|e| format!(" ({e})")).unwrap_or_default()
            ));
        }

        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        st.active = None;
        st.update_state(job.id, final_state, error);
    }
}

/// Process-wide shared Background Engine instance.
pub fn global() -> &'static BackgroundEngine {
    static ENGINE: OnceLock<BackgroundEngine> = OnceLock::new();
    ENGINE.get_or_init(|| BackgroundEngine::new(DEFAULT_QUEUE_CAPACITY))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn executes_jobs_in_priority_order() {
        let engine = BackgroundEngine::new(8);
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let (order_tx, order_rx) = mpsc::channel::<&'static str>();

        // Block the single worker briefly so we can enqueue multiple priorities deterministically.
        engine
            .submit(JobKind::Metadata, JobPriority::High, None, CancelToken::new(), move |_, _| {
                let _ = gate_rx.recv_timeout(Duration::from_secs(2));
                Ok(())
            })
            .unwrap();

        // Give worker a moment to pick up the gate job.
        std::thread::sleep(Duration::from_millis(20));

        let tx_low = order_tx.clone();
        engine
            .submit(JobKind::CacheMaintenance, JobPriority::Low, None, CancelToken::new(), move |_, _| {
                let _ = tx_low.send("low");
                Ok(())
            })
            .unwrap();

        let tx_high = order_tx.clone();
        engine
            .submit(JobKind::Install, JobPriority::High, None, CancelToken::new(), move |_, _| {
                let _ = tx_high.send("high");
                Ok(())
            })
            .unwrap();

        let tx_norm = order_tx;
        engine
            .submit(JobKind::Download, JobPriority::Normal, None, CancelToken::new(), move |_, _| {
                let _ = tx_norm.send("normal");
                Ok(())
            })
            .unwrap();

        let _ = gate_tx.send(());

        let got = vec![
            order_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            order_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            order_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        ];
        assert_eq!(got, vec!["high", "normal", "low"]);
    }

    #[test]
    fn enforces_bounded_queue_capacity() {
        let engine = BackgroundEngine::new(2);
        let (gate_tx, gate_rx) = mpsc::channel::<()>();

        engine
            .submit(JobKind::Download, JobPriority::Normal, None, CancelToken::new(), move |_, _| {
                let _ = gate_rx.recv_timeout(Duration::from_secs(2));
                Ok(())
            })
            .unwrap();
        std::thread::sleep(Duration::from_millis(20));

        engine
            .submit(JobKind::Download, JobPriority::Normal, None, CancelToken::new(), |_, _| Ok(()))
            .unwrap();
        engine
            .submit(JobKind::Download, JobPriority::Normal, None, CancelToken::new(), |_, _| Ok(()))
            .unwrap();

        let third = engine.submit(JobKind::Download, JobPriority::Normal, None, CancelToken::new(), |_, _| Ok(()));
        assert_eq!(third, Err(EngineError::QueueFull));

        let _ = gate_tx.send(());
    }

    #[test]
    fn rejects_duplicate_dedup_keys() {
        let engine = BackgroundEngine::new(4);
        let (gate_tx, gate_rx) = mpsc::channel::<()>();

        engine
            .submit(
                JobKind::CatalogUpdate,
                JobPriority::Normal,
                Some("catalog".into()),
                CancelToken::new(),
                move |_, _| {
                    let _ = gate_rx.recv_timeout(Duration::from_secs(2));
                    Ok(())
                },
            )
            .unwrap();

        let dup = engine.submit(
            JobKind::CatalogUpdate,
            JobPriority::Normal,
            Some("catalog".into()),
            CancelToken::new(),
            |_, _| Ok(()),
        );
        assert_eq!(dup, Err(EngineError::DuplicateJob));

        let _ = gate_tx.send(());
    }

    #[test]
    fn cancels_queued_job_before_execution() {
        let engine = BackgroundEngine::new(4);
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let ran = Arc::new(AtomicBool::new(false));
        let ran_bg = Arc::clone(&ran);

        engine
            .submit(JobKind::Download, JobPriority::Normal, None, CancelToken::new(), move |_, _| {
                let _ = gate_rx.recv_timeout(Duration::from_secs(2));
                Ok(())
            })
            .unwrap();
        std::thread::sleep(Duration::from_millis(20));

        let id = engine
            .submit(JobKind::Install, JobPriority::Normal, None, CancelToken::new(), move |_, _| {
                ran_bg.store(true, Ordering::SeqCst);
                Ok(())
            })
            .unwrap();

        assert!(engine.cancel(id));
        assert_eq!(engine.snapshot(id).unwrap().state, JobState::Cancelled);

        let _ = gate_tx.send(());
        engine.shutdown();
        assert!(!ran.load(Ordering::SeqCst));
    }

    #[test]
    fn retry_policy_backoff_is_bounded() {
        let p = RetryPolicy::NETWORK;
        assert_eq!(p.delay_for(1), Duration::from_millis(500));
        assert_eq!(p.delay_for(2), Duration::from_secs(1));
        assert_eq!(p.delay_for(3), Duration::from_secs(2));
        assert_eq!(p.delay_for(10), Duration::from_secs(15));
    }

    #[test]
    fn progress_throttle_limits_update_frequency() {
        let mut throttle = ProgressThrottle::new(Duration::from_millis(50));
        assert!(throttle.should_emit(false));
        assert!(!throttle.should_emit(false));
        assert!(throttle.should_emit(true));
        std::thread::sleep(Duration::from_millis(60));
        assert!(throttle.should_emit(false));
    }

    #[test]
    fn runtime_drives_async_timers_and_io() {
        let engine = BackgroundEngine::new(4);
        let (done_tx, done_rx) = mpsc::channel::<()>();
        engine
            .submit(JobKind::Download, JobPriority::High, None, CancelToken::new(), move |rt, _| {
                rt.block_on(async {
                    tokio::time::sleep(Duration::from_millis(15)).await;
                });
                let _ = done_tx.send(());
                Ok(())
            })
            .unwrap();
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("current_thread runtime must drive async timers");
    }

    #[test]
    fn records_failure_state() {
        let engine = BackgroundEngine::new(4);
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let id = engine
            .submit(JobKind::Verify, JobPriority::Normal, None, CancelToken::new(), move |_, _| {
                let _ = done_tx.send(());
                Err("checksum mismatch".into())
            })
            .unwrap();
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let snap = engine.snapshot(id).unwrap();
        assert_eq!(snap.state, JobState::Failed);
        assert_eq!(snap.error.as_deref(), Some("checksum mismatch"));
    }

    #[test]
    fn cancel_token_wakes_waiter_and_returns_immediately_when_already_cancelled() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let token = CancelToken::new();
            token.cancel();
            tokio::time::timeout(Duration::from_millis(200), token.cancelled())
                .await
                .expect("already-cancelled token must resolve immediately");

            let token2 = CancelToken::new();
            let trigger = token2.clone();
            let handle = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(15));
                trigger.cancel();
            });
            tokio::time::timeout(Duration::from_secs(2), token2.cancelled())
                .await
                .expect("waiter must wake on concurrent cancel");
            handle.join().unwrap();
        });
    }
}
