# Runtime trace events

Trace runs emit function entry and exit, graph-node entry and exit, branch
selection, bounded Watch snapshots, and panic events. Each event carries the
trace build ID, a monotonically increasing sequence number, a function ID, a
call ID, and a task ID. Node and branch events also carry a node ID. Boolean
branches record `true` or `false`; match arms record their zero-based arm index.
Loop nodes emit an entry and exit for each body iteration, and `while`
conditions record their final false result. Watch value rules and limits are
described in [`watch-values.md`](watch-values.md).

The event schema is [`TraceEvent`](../../src/project/tracing.rs). Runtime helpers
are embedded in the traced source at compile time. For Cargo targets the compiler
wrapper copies only mapped Rust sources to short-lived sibling files, redirects
external module declarations to those copies, and removes them after rustc exits.
The opened workspace `.rs` files and manifests are not edited. Standalone Trace
instruments the generated source in memory. Normal Run does not enable the
wrapper or emit runtime events.

Events are appended as JSON Lines to a temporary file capped at 8 MiB. Runtime
modules share file-locked sequence, call, and task counters, including across
crates.
Traced async functions, async blocks, and async closures run inside a future
polling scope. Awaited work inherits the current task ID; a future first polled
outside an active scope receives a new one. The scope is restored when polling
returns, including Pending, so reuse of an executor thread does not merge
separate tasks. A per-process sidecar carries the scope between embedded runtime
copies in linked crates. Synchronous code outside an async scope uses a stable
hash of its Rust thread ID. Traced async bodies add one boxed future, and
cross-crate scope propagation adds file-lock and sidecar I/O to each traced
poll.

The runner reads the file incrementally and sends events through a
512-entry nonblocking channel. When the file rolls over or the channel fills, it
emits a `Gap` event with the lost sequence range. The Console and Trace pane
report that range; the editor retains at most 512 recent events for the BP15.3
timeline.

Panic events carry a generic `panic` marker instead of the panic payload, which
may contain user data. Node events wrap the smallest mapped Rust statement, and
loops wrap each body iteration. This preserves local-variable scope while
providing execution boundaries for the graph viewer.

## Build check

`cargo check --workspace --all-targets --locked` compiles the IDE and embedded runtime.
The runner trace scenarios cover branches, loops, panic payload redaction, async
task identity across awaits and Pending, interleaved tasks on one thread,
task-scope propagation across embedded runtime copies, source staging without
workspace edits, and gap reporting when the bounded channel fills.

```powershell
cargo test -p blueprint-infrastructure --lib project::runner::trace_tests -- --nocapture
```
