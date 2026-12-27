//! Background async tasks with typed completion, timeout, and shutdown states.
//!
//! Tasks run on dedicated standard-library worker threads. Futures are polled
//! by a small safe executor and must be `Send + 'static`; this makes borrowed
//! stack captures fail at the call site rather than escape into background work.

use std::{
    collections::HashMap,
    fmt,
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
    thread,
    time::{Duration, Instant},
};

use super::timers::{TimerCallback, TimerControl, TimerError, TimerId, TimerScheduler};

/// Stable identifier for one background task.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TaskId(u64);

/// A typed terminal state returned when a task future completes.
#[derive(Debug, Eq, PartialEq)]
pub enum TaskOutcome<T> {
    /// The future completed successfully.
    Success(T),
    /// The future returned an application error.
    Error(String),
    /// The task was cancelled before it completed.
    Cancelled,
    /// A timeout expired. The task receives a cancellation request as well.
    TimedOut,
}

/// Error returned when a task cannot be started.
#[derive(Debug)]
pub enum TaskSpawnError {
    /// The task manager has stopped accepting work.
    ManagerStopped,
    /// The task identifier space has been exhausted.
    IdentifierExhausted,
    /// The operating system could not start a worker thread.
    WorkerStart(std::io::Error),
}

impl fmt::Display for TaskSpawnError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ManagerStopped => formatter.write_str("task manager is stopping"),
            Self::IdentifierExhausted => formatter.write_str("task identifier space exhausted"),
            Self::WorkerStart(error) => write!(formatter, "could not start task worker: {error}"),
        }
    }
}

impl std::error::Error for TaskSpawnError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::WorkerStart(error) => Some(error),
            Self::ManagerStopped | Self::IdentifierExhausted => None,
        }
    }
}

/// Cooperative cancellation signal passed to every background future.
#[derive(Clone, Default)]
pub struct CancellationToken {
    inner: Arc<CancellationState>,
}

#[derive(Default)]
struct CancellationState {
    cancelled: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

impl CancellationToken {
    /// Returns whether cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::Acquire)
    }

    /// Requests cancellation and wakes a future currently polled by the task worker.
    /// Returns `true` only for the first request.
    pub fn cancel(&self) -> bool {
        if self.inner.cancelled.swap(true, Ordering::AcqRel) {
            return false;
        }
        let waker = lock(&self.inner.waker).clone();
        if let Some(waker) = waker {
            waker.wake();
        }
        true
    }

    fn register_waker(&self, waker: &Waker) {
        let wake_now = {
            let mut current = lock(&self.inner.waker);
            if self.is_cancelled() {
                true
            } else {
                if current.as_ref().is_none_or(|old| !old.will_wake(waker)) {
                    *current = Some(waker.clone());
                }
                false
            }
        };
        if wake_now {
            waker.wake_by_ref();
        }
    }

    fn clear_waker(&self) {
        lock(&self.inner.waker).take();
    }
}

/// A future handle for a background task.
pub struct TaskHandle<T: Send + 'static> {
    id: TaskId,
    cancellation: CancellationToken,
    completion: Arc<Completion<T>>,
    cancel_on_drop: bool,
}

struct Completion<T> {
    state: Mutex<CompletionState<T>>,
}

struct CompletionState<T> {
    outcome: Option<TaskOutcome<T>>,
    finished: bool,
    waker: Option<Waker>,
}

impl<T: Send + 'static> TaskHandle<T> {
    /// Returns the stable identifier of this task.
    pub fn id(&self) -> TaskId {
        self.id
    }

    /// Requests cancellation. A running future is dropped by its worker after
    /// the next poll boundary; a blocking poll must return before shutdown finishes.
    pub fn cancel(&self) -> bool {
        let state = lock(&self.completion.state);
        if state.finished {
            return false;
        }
        self.cancellation.cancel()
    }

    /// Detaches the task from this handle. Its manager continues tracking it,
    /// and it can be canceled later by [`TaskManager::cancel`].
    pub fn detach(mut self) -> TaskId {
        self.cancel_on_drop = false;
        self.id
    }
}

impl<T: Send + 'static> Future for TaskHandle<T> {
    type Output = TaskOutcome<T>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut state = lock(&this.completion.state);
        if let Some(outcome) = state.outcome.take() {
            state.waker = None;
            return Poll::Ready(outcome);
        }
        if state
            .waker
            .as_ref()
            .is_none_or(|waker| !waker.will_wake(context.waker()))
        {
            state.waker = Some(context.waker().clone());
        }
        Poll::Pending
    }
}

impl<T: Send + 'static> Drop for TaskHandle<T> {
    fn drop(&mut self) {
        if !self.cancel_on_drop {
            return;
        }
        let state = lock(&self.completion.state);
        if !state.finished {
            self.cancellation.cancel();
        }
    }
}

/// A future that resolves with a task outcome or `TimedOut`.
pub struct TaskTimeout<T: Send + 'static> {
    task: Option<TaskHandle<T>>,
    timer: TimerControl,
    timer_id: TimerId,
}

impl<T: Send + 'static> Future for TaskTimeout<T> {
    type Output = TaskOutcome<T>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let Some(task) = this.task.as_mut() else {
            return Poll::Pending;
        };
        match Pin::new(task).poll(context) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(outcome) => {
                this.timer.cancel(this.timer_id);
                this.task.take();
                Poll::Ready(outcome)
            }
        }
    }
}

impl<T: Send + 'static> Drop for TaskTimeout<T> {
    fn drop(&mut self) {
        self.timer.cancel(self.timer_id);
        // Dropping the task handle requests cancellation without waiting.
        self.task.take();
    }
}

/// A bounded-wait summary from [`TaskManager::shutdown`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShutdownReport {
    /// Tasks that completed before the deadline.
    pub completed: usize,
    /// Tasks still running when the deadline expired.
    pub remaining: usize,
    /// Whether the deadline expired with work still running.
    pub timed_out: bool,
}

/// Owns background tasks and controls when new work is accepted.
pub struct TaskManager {
    inner: Arc<ManagerInner>,
}

struct ManagerInner {
    state: Mutex<ManagerState>,
    changed: Condvar,
}

struct ManagerState {
    accepting: bool,
    tasks: HashMap<TaskId, CancellationToken>,
}

impl TaskManager {
    /// Creates an accepting task manager.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ManagerInner {
                state: Mutex::new(ManagerState {
                    accepting: true,
                    tasks: HashMap::new(),
                }),
                changed: Condvar::new(),
            }),
        }
    }

    fn spawn<T, Factory, Fut>(&self, factory: Factory) -> Result<TaskHandle<T>, TaskSpawnError>
    where
        T: Send + 'static,
        Factory: FnOnce(CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, String>> + Send + 'static,
    {
        let id = next_task_id()?;
        let cancellation = CancellationToken::default();
        let completion = Arc::new(Completion {
            state: Mutex::new(CompletionState {
                outcome: None,
                finished: false,
                waker: None,
            }),
        });
        {
            let mut state = lock(&self.inner.state);
            if !state.accepting {
                return Err(TaskSpawnError::ManagerStopped);
            }
            state.tasks.insert(id, cancellation.clone());
        }

        let manager = Arc::clone(&self.inner);
        let worker_cancellation = cancellation.clone();
        let worker_completion = Arc::clone(&completion);
        let spawned = thread::Builder::new()
            .name(format!("rust-blueprint-task-{}", id.0))
            .spawn(move || {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    if worker_cancellation.is_cancelled() {
                        return None;
                    }
                    let future = factory(worker_cancellation.clone());
                    block_on_cancellable(future, &worker_cancellation)
                }));
                worker_cancellation.clear_waker();
                let outcome = match result {
                    Ok(Some(Ok(value))) if !worker_cancellation.is_cancelled() => {
                        TaskOutcome::Success(value)
                    }
                    Ok(Some(Err(error))) if !worker_cancellation.is_cancelled() => {
                        TaskOutcome::Error(error)
                    }
                    Ok(None) | Ok(Some(_)) => TaskOutcome::Cancelled,
                    Err(_) => TaskOutcome::Error("background task panicked".into()),
                };
                finish_completion(&worker_completion, outcome, &worker_cancellation);
                let mut state = lock(&manager.state);
                state.tasks.remove(&id);
                drop(state);
                manager.changed.notify_all();
            });

        match spawned {
            Ok(worker) => drop(worker),
            Err(error) => {
                let mut state = lock(&self.inner.state);
                state.tasks.remove(&id);
                drop(state);
                self.inner.changed.notify_all();
                return Err(TaskSpawnError::WorkerStart(error));
            }
        }

        Ok(TaskHandle {
            id,
            cancellation,
            completion,
            cancel_on_drop: true,
        })
    }

    fn cancel(&self, id: TaskId) -> bool {
        let cancellation = lock(&self.inner.state).tasks.get(&id).cloned();
        cancellation.is_some_and(|cancellation| cancellation.cancel())
    }

    /// Stops accepting new tasks, requests cancellation, and waits up to
    /// `timeout` for active futures to leave their polling loops.
    pub fn shutdown(&self, timeout: Duration) -> ShutdownReport {
        let (initial, cancellations) = {
            let mut state = lock(&self.inner.state);
            state.accepting = false;
            (
                state.tasks.len(),
                state.tasks.values().cloned().collect::<Vec<_>>(),
            )
        };
        for cancellation in cancellations {
            cancellation.cancel();
        }

        let deadline = Instant::now().checked_add(timeout);
        let mut state = lock(&self.inner.state);
        loop {
            let remaining = state.tasks.len();
            if remaining == 0 {
                return ShutdownReport {
                    completed: initial,
                    remaining: 0,
                    timed_out: false,
                };
            }
            let wait = deadline.map_or(Duration::from_secs(3600), |deadline| {
                deadline.saturating_duration_since(Instant::now())
            });
            if wait.is_zero() {
                return ShutdownReport {
                    completed: initial.saturating_sub(remaining),
                    remaining,
                    timed_out: true,
                };
            }
            state = match self.inner.changed.wait_timeout(state, wait) {
                Ok((state, _)) => state,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
    }

    fn stop_accepting(&self) {
        let cancellations = {
            let mut state = lock(&self.inner.state);
            state.accepting = false;
            state.tasks.values().cloned().collect::<Vec<_>>()
        };
        for cancellation in cancellations {
            cancellation.cancel();
        }
    }
}

impl Default for TaskManager {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TaskManager {
    fn drop(&mut self) {
        self.stop_accepting();
    }
}

/// Creates a task manager for background async work.
#[allow(dead_code)]
pub fn new_task_manager() -> TaskManager {
    TaskManager::new()
}

/// Starts a background future. The factory and produced future must be
/// `Send + 'static`, so stack borrows and non-thread-safe captures are rejected
/// by Rust at the graph call site.
#[allow(dead_code)]
pub fn spawn_async_task<T, Factory, Fut>(
    manager: &TaskManager,
    factory: Factory,
) -> Result<TaskHandle<T>, TaskSpawnError>
where
    T: Send + 'static,
    Factory: FnOnce(CancellationToken) -> Fut + Send + 'static,
    Fut: Future<Output = Result<T, String>> + Send + 'static,
{
    manager.spawn(factory)
}

/// Requests cancellation of an active task. Its future is dropped at the next
/// poll boundary, and the `TaskOutcome::Cancelled` branch becomes available.
#[allow(dead_code)]
pub fn cancel_task<T: Send + 'static>(task: &TaskHandle<T>) -> bool {
    task.cancel()
}

/// Adds a timer-driven timeout to an awaitable task. Expiration resolves the
/// future as `TimedOut` immediately and requests task cancellation.
#[allow(dead_code)]
pub fn timeout_task<T: Send + 'static>(
    task: TaskHandle<T>,
    scheduler: &TimerScheduler,
    timeout: Duration,
) -> Result<TaskTimeout<T>, TimerError> {
    let completion = Arc::clone(&task.completion);
    let cancellation = task.cancellation.clone();
    let timer = scheduler.control();
    let timeout_timer = timer.clone();
    let timer_id = timer.schedule_after(
        timeout,
        Arc::new(move || {
            let waker = {
                let mut state = lock(&completion.state);
                if state.finished {
                    None
                } else {
                    state.finished = true;
                    state.outcome = Some(TaskOutcome::TimedOut);
                    state.waker.take()
                }
            };
            cancellation.cancel();
            wake_task(waker);
        }) as TimerCallback,
    )?;
    Ok(TaskTimeout {
        task: Some(task),
        timer: timeout_timer,
        timer_id,
    })
}

/// Stops task admission, requests cancellation, and waits up to the deadline.
#[allow(dead_code)]
pub fn shutdown_tasks(manager: &TaskManager, timeout: Duration) -> ShutdownReport {
    manager.shutdown(timeout)
}

static SERVICE_TASK_MANAGER: std::sync::OnceLock<TaskManager> = std::sync::OnceLock::new();

fn service_task_manager() -> &'static TaskManager {
    SERVICE_TASK_MANAGER.get_or_init(TaskManager::new)
}

/// Starts a detached task owned by the process-wide service task manager.
/// Its `TaskId` can be passed to [`cancel_service_task`]. Errors are available
/// through `spawn_async_task` when a caller needs to await a typed outcome.
#[allow(dead_code)]
pub fn spawn_service_task<Factory, Fut>(factory: Factory) -> Result<TaskId, TaskSpawnError>
where
    Factory: FnOnce(CancellationToken) -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), String>> + Send + 'static,
{
    Ok(service_task_manager().spawn(factory)?.detach())
}

/// Requests cancellation of a detached process-wide service task.
#[allow(dead_code)]
pub fn cancel_service_task(id: TaskId) -> bool {
    SERVICE_TASK_MANAGER
        .get()
        .is_some_and(|manager| manager.cancel(id))
}

/// Stops service task admission, cancels active work, and waits up to `timeout`.
#[allow(dead_code)]
pub fn shutdown_service_tasks(timeout: Duration) -> ShutdownReport {
    SERVICE_TASK_MANAGER.get().map_or_else(
        || ShutdownReport {
            completed: 0,
            remaining: 0,
            timed_out: false,
        },
        |manager| manager.shutdown(timeout),
    )
}

fn finish_completion<T>(
    completion: &Completion<T>,
    outcome: TaskOutcome<T>,
    cancellation: &CancellationToken,
) {
    let mut outcome = Some(outcome);
    let waker = {
        let mut state = lock(&completion.state);
        if state.finished {
            None
        } else {
            state.finished = true;
            state.outcome = Some(match (cancellation.is_cancelled(), outcome.take()) {
                (true, _) | (false, None) => TaskOutcome::Cancelled,
                (false, Some(outcome)) => outcome,
            });
            state.waker.take()
        }
    };
    // If a timeout already won, the discarded outcome may own values with
    // user-defined destructors. Drop it after releasing completion state.
    let _ = catch_unwind(AssertUnwindSafe(|| drop(outcome)));
    wake_task(waker);
}

fn wake_task(waker: Option<Waker>) {
    if let Some(waker) = waker {
        // A caller-owned executor waker must not prevent the task worker from
        // unregistering itself during completion.
        let _ = catch_unwind(AssertUnwindSafe(|| waker.wake()));
    }
}

fn block_on_cancellable<Fut>(future: Fut, cancellation: &CancellationToken) -> Option<Fut::Output>
where
    Fut: Future,
{
    let thread = thread::current();
    let waker = Waker::from(Arc::new(ThreadWake(thread.clone())));
    let mut context = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if cancellation.is_cancelled() {
            return None;
        }
        cancellation.register_waker(&waker);
        if cancellation.is_cancelled() {
            return None;
        }
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => return Some(output),
            Poll::Pending => thread::park(),
        }
    }
}

struct ThreadWake(thread::Thread);

impl Wake for ThreadWake {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

fn next_task_id() -> Result<TaskId, TaskSpawnError> {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let mut current = NEXT_ID.load(Ordering::Relaxed);
    loop {
        let Some(next) = current.checked_add(1) else {
            return Err(TaskSpawnError::IdentifierExhausted);
        };
        match NEXT_ID.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Ok(TaskId(current)),
            Err(actual) => current = actual,
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
