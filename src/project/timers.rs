//! Nonblocking delay and timer scheduling for ordinary Rust projects.
//!
//! Each scheduler runs callbacks sequentially on its own worker thread. The
//! clock is monotonic, and tests can advance [`TestClock`] without sleeping.

use std::{
    collections::{HashMap, HashSet},
    fmt,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, Weak,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// Monotonic clock interface used by the timer scheduler.
pub trait Clock: Send + Sync + 'static {
    /// Time elapsed from an arbitrary origin. Values never move backwards.
    fn now(&self) -> Duration;
}

/// A globally unique handle for one scheduled delay or timer.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TimerId(u64);

/// Callback invoked when a delay or timer expires.
pub type TimerCallback = Arc<dyn Fn() + Send + Sync + 'static>;

/// Scheduling or fake-clock error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimerError {
    /// The deadline would exceed the maximum representable duration.
    DeadlineOverflow,
    /// Repeating timers require a positive interval.
    ZeroRepeatInterval,
    /// The globally unique timer ID space has been exhausted.
    IdentifierExhausted,
    /// Advancing the fake clock would exceed the maximum duration.
    ClockOverflow,
    /// The scheduler has already been stopped.
    SchedulerStopped,
}

impl fmt::Display for TimerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DeadlineOverflow => formatter.write_str("timer deadline is out of range"),
            Self::ZeroRepeatInterval => {
                formatter.write_str("repeating timer interval must be greater than zero")
            }
            Self::IdentifierExhausted => formatter.write_str("timer identifier space exhausted"),
            Self::ClockOverflow => formatter.write_str("fake clock is out of range"),
            Self::SchedulerStopped => formatter.write_str("timer scheduler has stopped"),
        }
    }
}

impl std::error::Error for TimerError {}

/// Manually advanced monotonic clock for deterministic timer tests.
#[derive(Clone, Default)]
pub struct TestClock {
    inner: Arc<TestClockInner>,
}

#[derive(Default)]
struct TestClockInner {
    now: Mutex<Duration>,
    wakers: Mutex<Vec<Weak<dyn Fn() + Send + Sync>>>,
}

impl TestClock {
    /// Creates a fake clock starting at zero.
    pub fn new() -> Self {
        Self::default()
    }

    /// Advances the clock and wakes schedulers that use it.
    pub fn advance(&self, amount: Duration) -> Result<(), TimerError> {
        {
            let mut now = lock(&self.inner.now);
            *now = now.checked_add(amount).ok_or(TimerError::ClockOverflow)?;
        }

        let wakers = {
            let mut registered = lock(&self.inner.wakers);
            let wakers = registered
                .iter()
                .filter_map(Weak::upgrade)
                .collect::<Vec<_>>();
            registered.retain(|waker| waker.strong_count() > 0);
            wakers
        };
        for wake in wakers {
            wake();
        }
        Ok(())
    }

    fn register_waker(&self, wake: &Arc<dyn Fn() + Send + Sync>) {
        lock(&self.inner.wakers).push(Arc::downgrade(wake));
    }
}

impl Clock for TestClock {
    fn now(&self) -> Duration {
        *lock(&self.inner.now)
    }
}

struct SystemClock {
    origin: Instant,
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// A scheduler whose callbacks run sequentially on a dedicated worker thread.
///
/// Dropping the scheduler prevents future callbacks and wakes its worker. A
/// callback already in progress is allowed to finish; dropping does not join
/// the worker and therefore does not block the caller.
pub struct TimerScheduler {
    core: Arc<Core>,
    worker: Option<JoinHandle<()>>,
    _clock_waker: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct Core {
    clock: Arc<dyn Clock>,
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    timers: HashMap<TimerId, TimerEntry>,
    running: HashSet<TimerId>,
    cancelled: HashSet<TimerId>,
    stopped: bool,
}

struct TimerEntry {
    due_at: Duration,
    interval: Option<Duration>,
    callback: TimerCallback,
}

/// Weak cancellation handle usable from a timer callback.
#[derive(Clone)]
pub struct TimerControl {
    core: Weak<Core>,
}

impl TimerScheduler {
    fn start(clock: Arc<dyn Clock>) -> std::io::Result<Self> {
        let core = Arc::new(Core {
            clock,
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
        });
        let worker_core = Arc::downgrade(&core);
        let worker = thread::Builder::new()
            .name("rust-blueprint-timers".into())
            .spawn(move || worker_loop(worker_core))?;
        Ok(Self {
            core,
            worker: Some(worker),
            _clock_waker: None,
        })
    }

    fn schedule(
        &self,
        delay: Duration,
        interval: Option<Duration>,
        callback: TimerCallback,
    ) -> Result<TimerId, TimerError> {
        schedule_core(&self.core, delay, interval, callback)
    }

    fn cancel(&self, id: TimerId) -> bool {
        cancel_core(&self.core, id)
    }

    /// Returns a weak handle for canceling work from a callback.
    pub fn control(&self) -> TimerControl {
        TimerControl {
            core: Arc::downgrade(&self.core),
        }
    }
}

impl Drop for TimerScheduler {
    fn drop(&mut self) {
        let timers = {
            let mut state = lock(&self.core.state);
            state.stopped = true;
            std::mem::take(&mut state.timers)
        };
        self.core.wake.notify_all();
        // Callback captures have user-defined destructors. Drop them without
        // holding scheduler state so teardown can safely re-enter cancellation.
        drop(timers);
        // Dropping JoinHandle detaches the worker instead of waiting on the
        // caller's thread. The worker exits as soon as an active callback ends.
        drop(self.worker.take());
    }
}

impl TimerControl {
    /// Cancels a pending timer or prevents a running repeating timer from
    /// being scheduled again. An already-started callback is not interrupted.
    pub fn cancel(&self, id: TimerId) -> bool {
        let Some(core) = self.core.upgrade() else {
            return false;
        };
        cancel_core(&core, id)
    }

    /// Schedules a one-shot callback through a weak scheduler handle.
    pub fn schedule_after(
        &self,
        delay: Duration,
        callback: TimerCallback,
    ) -> Result<TimerId, TimerError> {
        let core = self.core.upgrade().ok_or(TimerError::SchedulerStopped)?;
        schedule_core(&core, delay, None, callback)
    }
}

/// Creates a scheduler using the system's monotonic clock.
#[allow(dead_code)]
pub fn system_scheduler() -> std::io::Result<TimerScheduler> {
    TimerScheduler::start(Arc::new(SystemClock {
        origin: Instant::now(),
    }))
}

/// Creates a scheduler driven by a manually advanced fake clock.
#[allow(dead_code)]
pub fn test_scheduler(clock: TestClock) -> std::io::Result<TimerScheduler> {
    let mut scheduler = TimerScheduler::start(Arc::new(clock.clone()))?;
    let weak = Arc::downgrade(&scheduler.core);
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        if let Some(core) = weak.upgrade() {
            // Synchronize with the worker's condition check and wait. Merely
            // notifying here could lose a wake between those two operations.
            drop(lock(&core.state));
            core.wake.notify_all();
        }
    });
    clock.register_waker(&wake);
    scheduler._clock_waker = Some(wake);
    Ok(scheduler)
}

/// Creates a zero-based fake clock for deterministic scheduling tests.
#[allow(dead_code)]
pub fn new_test_clock() -> TestClock {
    TestClock::new()
}

/// Advances a fake clock and wakes its scheduler.
#[allow(dead_code)]
pub fn advance_test_clock(clock: &TestClock, amount: Duration) -> Result<(), TimerError> {
    clock.advance(amount)
}

/// Schedules a one-shot delay. The callback runs on the scheduler worker.
#[allow(dead_code)]
pub fn delay(
    scheduler: &TimerScheduler,
    duration: Duration,
    callback: TimerCallback,
) -> Result<TimerId, TimerError> {
    scheduler.schedule(duration, None, callback)
}

/// Schedules a one-shot timer and returns its cancellation handle.
#[allow(dead_code)]
pub fn set_timer(
    scheduler: &TimerScheduler,
    duration: Duration,
    callback: TimerCallback,
) -> Result<TimerId, TimerError> {
    scheduler.schedule(duration, None, callback)
}

/// Schedules a repeating timer. The next tick is scheduled after the previous
/// callback completes, so a slow callback does not cause a burst of missed ticks.
#[allow(dead_code)]
pub fn set_repeating_timer(
    scheduler: &TimerScheduler,
    interval: Duration,
    callback: TimerCallback,
) -> Result<TimerId, TimerError> {
    scheduler.schedule(interval, Some(interval), callback)
}

/// Cancels a pending timer, or stops a running repeating timer after its
/// current callback. Returns `false` for an unknown or already finished ID.
#[allow(dead_code)]
pub fn cancel_timer(scheduler: &TimerScheduler, id: TimerId) -> bool {
    scheduler.cancel(id)
}

fn schedule_core(
    core: &Core,
    delay: Duration,
    interval: Option<Duration>,
    callback: TimerCallback,
) -> Result<TimerId, TimerError> {
    if interval == Some(Duration::ZERO) {
        return Err(TimerError::ZeroRepeatInterval);
    }
    let due_at = core
        .clock
        .now()
        .checked_add(delay)
        .ok_or(TimerError::DeadlineOverflow)?;
    let id = next_id()?;
    let mut state = lock(&core.state);
    if state.stopped {
        return Err(TimerError::SchedulerStopped);
    }
    state.timers.insert(
        id,
        TimerEntry {
            due_at,
            interval,
            callback,
        },
    );
    drop(state);
    core.wake.notify_all();
    Ok(id)
}

fn cancel_core(core: &Core, id: TimerId) -> bool {
    let mut state = lock(&core.state);
    if let Some(timer) = state.timers.remove(&id) {
        drop(state);
        core.wake.notify_all();
        drop(timer);
        return true;
    }
    state.running.contains(&id) && state.cancelled.insert(id)
}

fn worker_loop(core: Weak<Core>) {
    loop {
        let Some(core) = core.upgrade() else {
            return;
        };
        let mut state = lock(&core.state);
        if state.stopped {
            return;
        }
        let next = state
            .timers
            .iter()
            .min_by_key(|(id, timer)| (timer.due_at, **id))
            .map(|(id, timer)| (*id, timer.due_at));
        match next {
            Some((_, due_at)) => {
                let now = core.clock.now();
                if due_at <= now {
                    drop(state);
                    dispatch_due(&core);
                } else {
                    let wait = (due_at - now).min(Duration::from_secs(3600));
                    state = match core.wake.wait_timeout(state, wait) {
                        Ok((state, _)) => state,
                        Err(poisoned) => poisoned.into_inner().0,
                    };
                    drop(state);
                }
            }
            None => {
                state = match core.wake.wait(state) {
                    Ok(state) => state,
                    Err(poisoned) => poisoned.into_inner(),
                };
                drop(state);
            }
        }
    }
}

fn dispatch_due(core: &Core) {
    loop {
        let due = {
            let mut state = lock(&core.state);
            if state.stopped {
                return;
            }
            let now = core.clock.now();
            let due_id = state
                .timers
                .iter()
                .filter(|(_, timer)| timer.due_at <= now)
                .min_by_key(|(id, timer)| (timer.due_at, **id))
                .map(|(id, _)| *id);
            let Some(id) = due_id else {
                return;
            };
            let Some(timer) = state.timers.remove(&id) else {
                continue;
            };
            state.running.insert(id);
            (id, timer)
        };

        let (id, timer) = due;
        let completed = catch_unwind(AssertUnwindSafe(|| (timer.callback)())).is_ok();
        let mut state = lock(&core.state);
        state.running.remove(&id);
        let cancelled = state.cancelled.remove(&id);
        if completed && !cancelled && !state.stopped {
            if let Some(interval) = timer.interval {
                if let Some(due_at) = core.clock.now().checked_add(interval) {
                    state.timers.insert(
                        id,
                        TimerEntry {
                            due_at,
                            interval: Some(interval),
                            callback: timer.callback,
                        },
                    );
                }
            }
        }
        drop(state);
        core.wake.notify_all();
    }
}

fn next_id() -> Result<TimerId, TimerError> {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let mut current = NEXT_ID.load(Ordering::Relaxed);
    loop {
        let Some(next) = current.checked_add(1) else {
            return Err(TimerError::IdentifierExhausted);
        };
        match NEXT_ID.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Ok(TimerId(current)),
            Err(actual) => current = actual,
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
