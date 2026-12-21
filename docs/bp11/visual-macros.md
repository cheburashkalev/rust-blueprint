# Visual macros

Visual macros are reusable Rust Blueprint graph fragments. They are separate from both collapsing a graph into a local view and extracting a Rust function.

## Create and expand

1. Select one or more nodes and open the node context menu.
2. Choose **Create Visual Macro…**, enter a unique name, and save it.
3. Find the macro under **Project → Visual Macros** in the action menu. Choosing it copies its nodes into the current graph at the menu position.
4. Reconnect the boundary inputs and outputs shown in the status line. Each expansion is an independent copy, so editing it does not change the saved macro or other expansions.

The project library is stored in `.rust-blueprint/visual-macros.json`. Creating a macro is a file-history operation and can be undone or redone with the editor's history commands.

## Boundary and dependency behavior

The saved fragment keeps its internal wires, node settings, relative positions, routes, notes, and fully contained comment frames. Wires crossing the selection are not recreated as external connections. Their endpoint node and pin names are saved as the macro's input/output list and shown when the macro is expanded, so the caller can reconnect them explicitly.

Each boundary port records its node, pin, name, value type constraint, and whether it carries execution flow. A branch can therefore expose more than one execution output. The action menu shows the named typed interface before expansion.

## Types and local names

When saving a visual macro, optional Rust type parameters can be declared with trait bounds, for example `T: Clone + Send`. When expanding it, bind every parameter by name, for example `T = i64`. The editor substitutes those types in node signatures and Rust syntax, including associated paths such as `T::default()`.

The expansion includes a generated Rust statement that checks each declared bound against the chosen type at compile time. It is connected before the function's existing execution path and has a note identifying it as a type contract check; it does not add a runtime call. Rust Blueprint currently supports type parameters, not lifetime or const parameters.

Local bindings in the fragment receive an instance-specific name, including references in Rust statements and captured format strings in formatting, `write!`, and assertion macros. Compiler-generated value names already use remapped node IDs, so expanding the same fragment twice does not collide.

## Versions, dependencies, and use sites

Saving a visual macro with an existing name adds a new immutable revision. Existing expansions stay pinned to the revision they used; new expansions use the latest revision. The graph sidecar stores the template ID, revision, root node, named boundary pins, and type arguments for each use site. Old project libraries receive a stable ID when read, so adding revision metadata does not require rewriting the project immediately.

When a newer revision is available, right-click a node in the expansion and choose **Update**, **Keep**, or **Make local copy**. Update rebuilds that expansion and reconnects external wires by boundary-port name. If a connected port was removed, a required type argument is missing, or a connection is no longer valid, the update fails without changing the graph. Keep pins the use site to its current revision and suppresses that update prompt until a newer revision is added. Make local copy removes template provenance while keeping the current editable nodes.

Saving a template that includes a complete expansion records its exact revision as a dependency. Saving only part of an expansion treats those selected nodes as a local copy. The library rejects missing revisions, dependency cycles, and dependency chains deeper than 32 levels before expansion. Saving a new revision lists affected use sites in the status line.

Node calls and other ordinary Rust references are still copied as stored in the fragment. A template can therefore refer to functions, types, or local bindings unavailable in another function or project. Visual-template dependency tracking does not yet validate those Rust references. Rename/delete management, automatic pin binding across interface changes, and cross-project library synchronization remain later work in BP12.

Visual macros expand as graph fragments inside Rust functions. They do not create `macro_rules!` definitions or other Rust macros in source code.

The boundary, type substitution, trait-bound, and two-instance hygiene scenarios are covered by `bp122_*` tests in [visual_macro_tests.rs](../../src/gpui_editor/visual_macro_tests.rs). Trait checks compile a valid type and reject a type that does not implement the declared bound.
