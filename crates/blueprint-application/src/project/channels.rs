//! Bounded, synchronous channels for typed message passing in Rust projects.
//!
//! Operations are nonblocking so a graph node never silently waits for queue
//! space or a message. The capacity is fixed at creation time; zero capacity
//! is rejected because it would require rendezvous semantics.

use std::{
    collections::VecDeque,
    fmt,
    sync::{Arc, Mutex, MutexGuard},
};

/// Why a bounded channel could not be created.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChannelCreateError {
    /// This channel implementation requires at least one queued message slot.
    ZeroCapacity,
}

impl fmt::Display for ChannelCreateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroCapacity => formatter.write_str("channel capacity must be greater than zero"),
        }
    }
}

impl std::error::Error for ChannelCreateError {}

/// A typed sending endpoint. Clones share the same bounded queue.
pub struct ChannelSender<T: Send> {
    state: Arc<Mutex<State<T>>>,
}

/// The single receiving endpoint for a typed channel.
pub struct ChannelReceiver<T: Send> {
    state: Arc<Mutex<State<T>>>,
}

struct State<T> {
    queue: VecDeque<T>,
    capacity: usize,
    sender_count: usize,
    receiver_alive: bool,
    closed: bool,
}

/// A message could not be sent. The owned message is returned to the caller.
#[derive(Debug, Eq, PartialEq)]
pub enum ChannelSendError<T> {
    /// The queue has reached its configured capacity.
    Full(T),
    /// The channel was explicitly closed to new messages.
    Closed(T),
    /// The receiving endpoint was dropped or disconnected.
    Disconnected(T),
}

impl<T> fmt::Display for ChannelSendError<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full(_) => formatter.write_str("channel queue is full"),
            Self::Closed(_) => formatter.write_str("channel is closed"),
            Self::Disconnected(_) => formatter.write_str("channel receiver is disconnected"),
        }
    }
}

impl<T: fmt::Debug> std::error::Error for ChannelSendError<T> {}

/// Why a nonblocking receive produced no message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChannelReceiveError {
    /// The queue is empty and at least one sender remains connected.
    Empty,
    /// The channel was explicitly closed and its queued messages were drained.
    Closed,
    /// All senders were dropped and the queued messages were drained, or the
    /// receiver was explicitly disconnected.
    Disconnected,
}

impl fmt::Display for ChannelReceiveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("channel queue is empty"),
            Self::Closed => formatter.write_str("channel is closed and drained"),
            Self::Disconnected => formatter.write_str("channel endpoint is disconnected"),
        }
    }
}

impl std::error::Error for ChannelReceiveError {}

impl<T: Send> Clone for ChannelSender<T> {
    fn clone(&self) -> Self {
        {
            let mut state = lock(&self.state);
            state.sender_count = state
                .sender_count
                .checked_add(1)
                .unwrap_or_else(|| panic!("channel sender count exhausted"));
        }
        Self {
            state: Arc::clone(&self.state),
        }
    }
}

impl<T: Send> Drop for ChannelSender<T> {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        state.sender_count = state.sender_count.saturating_sub(1);
    }
}

impl<T: Send> Drop for ChannelReceiver<T> {
    fn drop(&mut self) {
        disconnect(&self.state);
    }
}

/// Creates a channel with a fixed, nonzero queue capacity.
///
/// The receiver is unique and not cloneable. Sender clones may be used from
/// multiple threads, and each message is removed by exactly one receive call.
pub fn bounded_channel<T: Send>(
    capacity: usize,
) -> Result<(ChannelSender<T>, ChannelReceiver<T>), ChannelCreateError> {
    if capacity == 0 {
        return Err(ChannelCreateError::ZeroCapacity);
    }
    let state = Arc::new(Mutex::new(State {
        queue: VecDeque::new(),
        capacity,
        sender_count: 1,
        receiver_alive: true,
        closed: false,
    }));
    Ok((
        ChannelSender {
            state: Arc::clone(&state),
        },
        ChannelReceiver { state },
    ))
}

/// Tries to enqueue one typed message without waiting.
///
/// Disconnection takes precedence over explicit closure, which takes
/// precedence over the full-queue result.
#[allow(dead_code)]
pub fn try_send<T: Send>(sender: &ChannelSender<T>, message: T) -> Result<(), ChannelSendError<T>> {
    let mut state = lock(&sender.state);
    if !state.receiver_alive {
        return Err(ChannelSendError::Disconnected(message));
    }
    if state.closed {
        return Err(ChannelSendError::Closed(message));
    }
    if state.queue.len() >= state.capacity {
        return Err(ChannelSendError::Full(message));
    }
    state.queue.push_back(message);
    Ok(())
}

/// Tries to receive one message without waiting.
///
/// Queued messages are delivered before a closed or disconnected state is
/// reported. An empty, open queue returns [`ChannelReceiveError::Empty`].
#[allow(dead_code)]
pub fn try_receive<T: Send>(receiver: &ChannelReceiver<T>) -> Result<T, ChannelReceiveError> {
    let mut state = lock(&receiver.state);
    if !state.receiver_alive {
        return Err(ChannelReceiveError::Disconnected);
    }
    if let Some(message) = state.queue.pop_front() {
        return Ok(message);
    }
    if state.closed {
        return Err(ChannelReceiveError::Closed);
    }
    if state.sender_count == 0 {
        return Err(ChannelReceiveError::Disconnected);
    }
    Err(ChannelReceiveError::Empty)
}

/// Closes the shared channel to all sender clones. Already queued messages
/// remain available to the receiver.
#[allow(dead_code)]
pub fn close_channel<T: Send>(sender: &ChannelSender<T>) -> bool {
    let mut state = lock(&sender.state);
    if !state.receiver_alive || state.closed {
        return false;
    }
    state.closed = true;
    true
}

/// Disconnects the receiver and discards any queued messages.
///
/// Returns `true` only for the call that first disconnects this channel.
#[allow(dead_code)]
pub fn disconnect_receiver<T: Send>(receiver: &ChannelReceiver<T>) -> bool {
    disconnect(&receiver.state)
}

/// Returns the fixed queue capacity chosen when this channel was created.
#[allow(dead_code)]
pub fn capacity<T: Send>(sender: &ChannelSender<T>) -> usize {
    lock(&sender.state).capacity
}

fn disconnect<T>(state: &Arc<Mutex<State<T>>>) -> bool {
    let queued = {
        let mut state = lock(state);
        if !state.receiver_alive {
            return false;
        }
        state.receiver_alive = false;
        std::mem::take(&mut state.queue)
    };
    // Payload destructors are user code; drop them after releasing the lock.
    drop(queued);
    true
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
