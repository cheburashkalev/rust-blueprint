# Source breakpoints

The editor saves source breakpoints in settings, shows their markers in the
Source gutter, and lists them in the Trace pane. A marker click adds or removes
a breakpoint. The list can enable, disable, move a breakpoint to the selected
source line, remove it, or navigate back to its file. Breakpoint changes are
locked while a run is active and are sent at the start of the next debug run.

Each breakpoint is anchored to its source path, normalized line text, and the
nearest non-empty lines before and after it. When graph edits rewrite the Rust
source, a unique line match relocates the breakpoint. If its line disappeared or
the context matches multiple places, the breakpoint stays in the list as
**Unbound** and no marker is shown at the old line. Clicking a line marker at that
location reattaches the saved breakpoint to the current text.

Choose a DAP adapter executable in the Trace pane. The adapter is user-provided
and is not bundled with the IDE; CodeLLDB (`codelldb.exe` on Windows) is the
adapter used by the earlier [DAP experiment](debug-control-experiment.md). See
the [CodeLLDB launch configuration](https://github.com/vadimcn/codelldb/blob/master/MANUAL.md#starting-a-new-debug-session)
for its launch settings. Running a Cargo project with one or more enabled
and bound source breakpoints builds the selected executable target with Cargo's
development profile, starts a DAP session, and sends each source file's complete
enabled-breakpoint set. DAP `setBreakpoints` replies and later breakpoint-change
events update the list with the adapter's verified source line and message. A
pure expression may not have its own executable instruction; the adapter may
resolve it to a different Rust line, which the list then displays as the actual
stop location. This follows the DAP rule that breakpoint state may change after
the initial response, reported by a later
[breakpoint event](https://github.com/microsoft/debug-adapter-protocol/blob/main/specification.md#events_breakpoint).

Run starts this debug session when a bound breakpoint is enabled. Pressing Run
again uses DAP `terminate` to stop the process, including while it is paused.
Continue and step controls, stack frames, locals, and node execution timestamps
are implemented in [BP16.3](debug-controls.md). If no
breakpoint is enabled, Run keeps the normal Cargo path. The debugger currently
requires an executable Cargo target; standalone graphs and non-executable Cargo
targets do not launch a DAP session.

## Checks

The breakpoint store tests cover source insertion and relocation, removed source
lines, duplicate lines with matching and ambiguous context, enable/disable,
move/remove operations, and adapter-reported locations. `cargo check` compiles
the DAP transport, Cargo debug launch, gutter, and Trace-pane controls. The
manual CodeLLDB protocol experiment is recorded in
[debug-control-experiment.md](debug-control-experiment.md). The automated
CodeLLDB runner scenario for BP16.3 is documented in
[debug-controls.md](debug-controls.md); visual review of the updated debugger
panel and the broader BP16.4 scenarios remain separate checks.
