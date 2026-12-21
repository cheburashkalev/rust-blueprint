//! A synchronous, typed event dispatcher included in newly created projects.
//!
//! Each registration receives its own ID and is called in registration order.
//! A dispatch snapshots the current IDs: listeners added during a callback are
//! not called by that dispatch, while listeners removed before their turn are
//! skipped. Callbacks are never invoked while the dispatcher lock is held.

use std::sync::{
    Arc, Mutex, MutexGuard,
    atomic::{AtomicU64, Ordering},
};

/// An independently removable registration in an [`EventDispatcher`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SubscriptionId(u64);

/// A callback accepted by [`EventDispatcher::bind`].
pub type EventListener<T> = Arc<dyn Fn(&T) + Send + Sync + 'static>;

struct Listener<T> {
    id: SubscriptionId,
    callback: EventListener<T>,
}

struct State<T> {
    listeners: Vec<Listener<T>>,
}

/// Synchronously broadcasts owned payloads to typed listeners.
///
/// Clones refer to the same dispatcher. Registering the same callback more
/// than once creates independent subscriptions with distinct IDs. Calls are
/// synchronous and nested calls run immediately, depth first.
pub struct EventDispatcher<T: 'static> {
    state: Arc<Mutex<State<T>>>,
}

impl<T: 'static> Clone for EventDispatcher<T> {
    fn clone(&self) -> Self {
        Self {
            state: Arc::clone(&self.state),
        }
    }
}

impl<T: 'static> Default for EventDispatcher<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: 'static> EventDispatcher<T> {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                listeners: Vec::new(),
            })),
        }
    }

    /// Adds a listener and returns a globally unique ID for this registration.
    ///
    /// Binding never deduplicates callbacks. If the ID space is exhausted,
    /// registration panics rather than reusing an ID that may still be live.
    pub fn bind(&self, callback: EventListener<T>) -> SubscriptionId {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let mut current = NEXT_ID.load(Ordering::Relaxed);
        let id = loop {
            let Some(next) = current.checked_add(1) else {
                panic!("Event dispatcher subscription ID space exhausted");
            };
            match NEXT_ID.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => break current,
                Err(actual) => current = actual,
            }
        };
        let id = SubscriptionId(id);
        self.lock().listeners.push(Listener { id, callback });
        id
    }

    /// Removes exactly the registration represented by `id`.
    ///
    /// Returns `false` if this ID is no longer registered with this dispatcher.
    pub fn unbind(&self, id: SubscriptionId) -> bool {
        let removed = {
            let mut state = self.lock();
            state
                .listeners
                .iter()
                .position(|listener| listener.id == id)
                .map(|index| state.listeners.remove(index))
        };
        removed.is_some()
    }

    /// Calls the listeners that remain registered, in registration order.
    ///
    /// The return value is the number of callbacks invoked. Listeners added
    /// during this call are deferred until the next call. A listener removed
    /// before its turn is skipped. If another thread removes a listener after
    /// its callback has been selected for invocation, that in-flight callback
    /// may finish.
    pub fn call(&self, payload: T) -> usize {
        let ids: Vec<_> = self
            .lock()
            .listeners
            .iter()
            .map(|listener| listener.id)
            .collect();
        let mut invoked = 0;
        for id in ids {
            let callback = self
                .lock()
                .listeners
                .iter()
                .find(|listener| listener.id == id)
                .map(|listener| Arc::clone(&listener.callback));
            if let Some(callback) = callback {
                callback(&payload);
                invoked += 1;
            }
        }
        invoked
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Creates a typed dispatcher value for use as an application-owned handle.
#[allow(dead_code)]
pub fn new_dispatcher<T: 'static>() -> EventDispatcher<T> {
    EventDispatcher::new()
}

/// Registers a listener through the free-function interface used by graph calls.
#[allow(dead_code)]
pub fn bind<T: 'static>(
    dispatcher: &EventDispatcher<T>,
    callback: EventListener<T>,
) -> SubscriptionId {
    dispatcher.bind(callback)
}

/// Removes one listener through the free-function interface used by graph calls.
#[allow(dead_code)]
pub fn unbind<T: 'static>(dispatcher: &EventDispatcher<T>, id: SubscriptionId) -> bool {
    dispatcher.unbind(id)
}

/// Broadcasts one typed payload through the free-function interface used by graph calls.
#[allow(dead_code)]
pub fn call<T: 'static>(dispatcher: &EventDispatcher<T>, payload: T) -> usize {
    dispatcher.call(payload)
}
