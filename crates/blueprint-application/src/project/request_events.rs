//! Request-local event delivery and state handles for HTTP handlers.
//!
//! Application state is owned and `'static`; request state is borrowed and
//! request listeners may borrow only for the lifetime of their dispatcher.

use std::sync::Arc;

/// Cloneable application-owned state suitable for sharing between handlers.
///
/// The `'static` bound prevents request borrows from being stored here.
pub struct ApplicationState<T: Send + Sync + 'static> {
    value: Arc<T>,
}

impl<T: Send + Sync + 'static> Clone for ApplicationState<T> {
    fn clone(&self) -> Self {
        Self {
            value: Arc::clone(&self.value),
        }
    }
}

impl<T: Send + Sync + 'static> ApplicationState<T> {
    /// Creates application state from an owned value.
    pub fn new(value: T) -> Self {
        Self {
            value: Arc::new(value),
        }
    }

    /// Shares an existing application-owned value.
    pub fn from_shared(value: Arc<T>) -> Self {
        Self { value }
    }

    /// Borrows the application-owned value.
    pub fn get(&self) -> &T {
        &self.value
    }

    /// Clones the shared application-owned handle.
    pub fn shared(&self) -> Arc<T> {
        Arc::clone(&self.value)
    }
}

/// A borrowed view of data owned by one HTTP request.
pub struct RequestState<'request, Request: ?Sized> {
    value: &'request Request,
}

impl<'request, Request: ?Sized> Copy for RequestState<'request, Request> {}

impl<'request, Request: ?Sized> Clone for RequestState<'request, Request> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'request, Request: ?Sized> RequestState<'request, Request> {
    /// Creates a request-scoped view without taking ownership of the request data.
    pub fn new(value: &'request Request) -> Self {
        Self { value }
    }

    /// Borrows the request data for no longer than this request scope.
    pub fn get(&self) -> &'request Request {
        self.value
    }
}

/// The ID of one listener registered in a request-local event dispatcher.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RequestSubscriptionId(u64);

/// A request listener can borrow request data, but cannot outlive its scope.
pub type RequestEventListener<'request, T> = Arc<dyn Fn(&T) + Send + Sync + 'request>;

struct Listener<'request, T> {
    id: RequestSubscriptionId,
    callback: RequestEventListener<'request, T>,
}

/// Synchronous typed event delivery limited to one request.
///
/// Unlike [`crate::event_dispatcher::EventDispatcher`], this dispatcher does
/// not use a process-wide registry and its callbacks may borrow request data.
/// Its lifetime is tied to the request data from which it was created.
pub struct RequestEventDispatcher<'request, T: 'request> {
    state: Arc<std::sync::Mutex<State<'request, T>>>,
    _request_scope: std::marker::PhantomData<&'request ()>,
}

impl<'request, T: 'request> Clone for RequestEventDispatcher<'request, T> {
    fn clone(&self) -> Self {
        Self {
            state: Arc::clone(&self.state),
            _request_scope: std::marker::PhantomData,
        }
    }
}

impl<'request, T: 'request> RequestEventDispatcher<'request, T> {
    /// Registers a listener in call order.
    pub fn bind(&self, callback: RequestEventListener<'request, T>) -> RequestSubscriptionId {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let mut current = NEXT_ID.load(std::sync::atomic::Ordering::Relaxed);
        let id = loop {
            let Some(next) = current.checked_add(1) else {
                panic!("Request event subscription ID space exhausted");
            };
            match NEXT_ID.compare_exchange_weak(
                current,
                next,
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
            ) {
                Ok(_) => break current,
                Err(actual) => current = actual,
            }
        };
        let id = RequestSubscriptionId(id);
        self.lock().listeners.push(Listener { id, callback });
        id
    }

    /// Removes one listener from this request scope.
    pub fn unbind(&self, id: RequestSubscriptionId) -> bool {
        let mut state = self.lock();
        let Some(index) = state
            .listeners
            .iter()
            .position(|listener| listener.id == id)
        else {
            return false;
        };
        state.listeners.remove(index);
        true
    }

    /// Delivers an owned payload to active listeners in registration order.
    ///
    /// The listener IDs are snapshotted first. Listeners added during delivery
    /// wait until the next call; listeners removed before their turn are skipped.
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

    fn lock(&self) -> std::sync::MutexGuard<'_, State<'request, T>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

struct State<'request, T> {
    listeners: Vec<Listener<'request, T>>,
}

/// Creates application state for sharing between HTTP requests.
#[allow(dead_code)]
pub fn new_application_state<T: Send + Sync + 'static>(value: T) -> ApplicationState<T> {
    ApplicationState::new(value)
}

/// Creates a request-scoped borrowed view.
#[allow(dead_code)]
pub fn new_request_state<'request, Request: ?Sized>(
    value: &'request Request,
) -> RequestState<'request, Request> {
    RequestState::new(value)
}

/// Creates a request-local event dispatcher.
#[allow(dead_code)]
pub fn new_request_dispatcher<'request, Request: ?Sized, Event: 'request>(
    _: RequestState<'request, Request>,
) -> RequestEventDispatcher<'request, Event> {
    RequestEventDispatcher {
        state: Arc::new(std::sync::Mutex::new(State {
            listeners: Vec::new(),
        })),
        _request_scope: std::marker::PhantomData,
    }
}
