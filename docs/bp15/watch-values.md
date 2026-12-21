# Safe Watch values

Trace records Watch values only for explicitly typed scalar bindings: booleans,
characters, integer and floating-point primitives, immutable references to those
values or `str`, and the explicit standard-library path
`::std::string::String`. Untyped locals, type aliases, aggregates, collections,
and user-defined values are not formatted. This keeps aggregate depth at zero
and avoids imposing `Debug` or `Clone` on project types. Standard strings are
formatted through a temporary shared borrow which ends with the Watch call.

Function parameters are sampled at entry. Initialized `let` bindings are
sampled after their declaration, and direct assignment or compound assignment
statements update the sample in the same lexical block. Mutations hidden inside
method calls, nested blocks, destructuring, and unsupported types are not
observed. Watch calls never retain references beyond the synchronous formatting
call.

Formatted values are capped at 160 Unicode characters, with an ellipsis when
truncated. Names are capped at 64 characters. Names containing common secret
markers such as `password`, `secret`, `token`, `credential`, `auth`, or common
key suffixes are recorded as `[redacted]` without evaluating the value. This is
a conservative name-based filter; use a secret-bearing identifier name so the
value is omitted from the trace.

Watch records use the existing 8 MiB runtime trace file, bounded event channel,
and 512-event IDE history. The Trace pane shows the latest value for each name
and call instance, and the timeline retains the individual Watch records.
