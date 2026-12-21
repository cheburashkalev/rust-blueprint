# Trace viewer

The **Trace** dock pane shows the newest runtime events, including function and
node boundaries, branch choices, errors, and `Gap` records. The timeline keeps
the same 512-event ring buffer as the runner and shows up to 160 recent rows at
once. Gap rows remain visible when an instance filter is active so lost events
are not mistaken for a complete trace.

Each call ID is an execution instance. The instance chips filter the event list
and the wire overlay to that call; **All instances** restores the complete
timeline. Clicking a mapped event opens its Rust function in Source, scrolls to
the mapped node or function range, and selects the corresponding graph node
when it belongs to the open graph. A standalone graph has generated trace
source, so it has no Rust file to open.

The Watch section displays the latest supported value for each name and call.
Individual Watch updates also remain in the event timeline.

The canvas highlights only flow links whose source and destination nodes occur
consecutively as `NodeEnter` events in the same function, call, and task. The
overlay matches exact output and input pins, and dims other links while a
traversed link is available. Other function calls, data links, and unrelated
async tasks do not contribute to the active graph's overlay.

**Pause view** freezes a copy of the current timeline for inspection. It does
not pause, stop, or throttle the traced process; incoming events continue into
the live 512-event ring. **Resume view** switches back to the current ring. If
the graph or source changes after the run, the old timeline remains readable,
but wire highlighting and source navigation are disabled because its map no
longer describes the current editor state.
