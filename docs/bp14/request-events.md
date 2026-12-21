# HTTP request as an event source

HTTP route handlers are request-scoped entry points in Entry Points. They can
dispatch typed events inside the current handler while application-wide events
continue to use `EventDispatcher<T>` from [`events.md`](events.md).

## Separate state lifetimes

`ApplicationState<T>` owns an `Arc<T>` and requires `T: Send + Sync + 'static`.
Create it when the service starts and pass clones to handlers using Axum's
normal `State` extractor. Request data cannot be stored in it because Rust
rejects values that borrow from a request.

```rust
use crate::request_events::{new_application_state, ApplicationState};

let application = new_application_state(AppData::default());
let router = axum::Router::new()
    .route("/items", axum::routing::post(handle_item))
    .with_state(application);

async fn handle_item(
    axum::extract::State(application): axum::extract::State<ApplicationState<AppData>>,
    body: String,
) {
    // `application` is shared by all requests handled by this router.
}
```

`RequestState<'request, Request>` is a copyable borrowed view of one request.
`RequestEventDispatcher<'request, Event>` owns the listener registry and is
created from that view. Its lifetime is tied to the borrowed request data, so
even an empty dispatcher cannot outlive that data. One dispatcher has one event
payload type; use an enum when a handler needs several event variants. Listeners
may borrow request data and are dropped when the dispatcher is dropped.

The HTTP handler can use the same typed operations as graph-call nodes:

```rust
use crate::request_events::{
    new_request_dispatcher, new_request_state, RequestEventListener,
};
use std::sync::{Arc, Mutex};

fn process_request(body: String) -> Vec<String> {
    let request = new_request_state(&body);
    let events = new_request_dispatcher::<_, String>(request);
    let seen = Arc::new(Mutex::new(Vec::new()));

    let capture = Arc::clone(&seen);
    let listener: RequestEventListener<'_, String> = Arc::new(move |event| {
        capture.lock().unwrap().push(format!("first: {event}"));
    });
    let id = events.bind(listener);
    events.call(body);
    events.unbind(id);

    seen.lock().unwrap().clone()
}
```

Two concurrent requests get separate dispatcher registries. Each dispatcher
calls listeners in registration order; `unbind` affects only that
request. Request callbacks run synchronously and are never kept in the
application-wide dispatcher. Long-running work should receive owned data and
use the task runtime instead.

## IDE integration and installation

The Entry Points labels HTTP entries as `Request scope`. The request-state and
request-event helpers are indexed into `Project::State::Application`,
`Project::State::Request`, and `Project::Events::Request`, so they are
available as typed Rust call nodes while editing the handler function.

New Binary, Library, and HTTP API projects install `request_events` alongside
`event_dispatcher`; generated Cargo projects receive the same modules. The
existing app-wide dispatcher remains appropriate for `'static` listeners and
events that must reach unrelated requests.

## Checks

Tests run two request scopes concurrently and verify listener order and
isolation while their application state is shared. They verify unbinding,
callback cleanup, access to borrowed request data in generated code, helper
indexing, and compiler rejection when request data or its event scope is
returned into application lifetime.
