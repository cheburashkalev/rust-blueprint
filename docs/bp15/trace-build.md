# Trace build identity and source map

The **Trace** command is a separate run mode beside **Run**. It assigns a new
128-bit build ID, retains the trace map with the run job, and builds Cargo
targets under a trace-specific target directory. A normal Run keeps using the
normal Cargo target and does not receive trace environment variables.

The source map covers Rust functions reachable from package targets in the
workspace. Each function ID includes its package, source file, module, owner,
trait implementation when present, name, and source offset. Its entries map
`NodeId` values to UTF-8 byte ranges in the original `.rs` file. Node IDs are
scoped by function, so equal numeric IDs in different functions remain distinct.

The runner serializes the map to `trace-map.json` in a temporary run directory
and passes its path and matching build ID through
`RUST_BLUEPRINT_TRACE_MAP` and `RUST_BLUEPRINT_TRACE_BUILD_ID`. The IDE keeps
the same map alongside the `RunJob`, allowing later runtime events to resolve
against the exact build that produced them. The temporary map is removed when
the run ends. No trace helper calls are written into workspace `.rs` files.

This step establishes the separate build and identity contract. Runtime events
consume this map under the [BP15.2 event contract](runtime-events.md).

## Checks

`cargo test --locked --bin rust-blueprint trace_` verifies build ID uniqueness,
function and node range validation, mapping across private modules, delivery of
the matching map to a traced Cargo process, and unchanged workspace source.
