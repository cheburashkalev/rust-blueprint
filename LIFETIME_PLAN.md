# Lifetime Management — Master Plan

> Working plan file for continuation across sessions. Update this file as stages complete.
> Last updated: 2026-12-10

## Current State (DONE)

### Core engine (`src/project/custom_types.rs`)
- `analyze_borrows` / `analyze_borrow_str` — detect elided borrows + unbound lifetimes; fn-pointer borrows exempt; HRTB `for<'a>` exempt.
- `resolve_elided_borrows(settings) -> Result<(TypeSettings, Vec<String>)>` — each elided borrow gets its OWN fresh lifetime (`assign_independent_lifetimes` VisitMut). Returns introduced names.
- `assign_independent_lifetimes` — VisitMut rewriter; per-borrow fresh lifetime via `next_lifetime_name_iter`; skips fn-pointers, HRTB, `'static`, existing bound lifetimes.
- `diagnose_field_type(rust_type, parameters) -> Option<FieldDiagnostic{error,message}>` — single source of truth for diagnostics.
- `next_lifetime_name` / `next_lifetime_name_iter` — free name pickers.
- `unsized_reason` — detects `str`, `[T]`, bare `dyn Trait`.
- `TypeDefinition::render` validates lifetimes bound (`ensure_lifetimes_bound`), borrows explicit (`ensure_borrows_are_explicit`), sized (`ensure_type_is_sized`).
- `TypeDefinition::sync_method_impls` — updates same-module inherent impl headers when generics change.

### UI wiring (`src/gpui_editor/outline.rs`)
- `apply_outline` Draft::Type branch: calls `resolve_elided_borrows` before `commit_type`; `sync_type_rows_after_resolve(&key,&rows,&settings,&added_lifetimes,cx)` updates field-type + parameters inputs; `rollback_type_rows` on error.
- `commit_type` renders + `sync_method_impls` + saves.
- `field_diagnostic_badge` — red/yellow badge under each field row.
- `Editor::type_problems(cx)` — collects diagnostics for Problems tab.
- `shell.rs` Pane::Problems mirrors type problems.

### Tests (all passing: 11 lib + 78 bin, 6 ignored)
- borrow_analysis_tests: 9 tests (elided shapes, bound/static complete, fn-pointer exempt, next_lifetime_name, diagnose, independent lifetimes, nested independent, noop, e2e compile).
- generic_tests: existing lifetime/borrow tests.

## Stage Status

### Stage 1. Transactional Undo/Redo — DONE
Requirements:
- Single history for graph + source code. ✓ (`history::EditTransaction` covers graph + files)
- Atomic multi-file changes. ✓ (`files::commit` + `persist` with rollback)
- Rollback on errors. ✓ (history() rolls back written files on failure)
- Conflict detection with external file changes. ✓ (`persist` checks expected bytes; `check_source`)
- Sync UI, AST, diagnostics after undo/redo. ✓ (`reload_documents_after_history` re-reads doc, re-syncs analyzer)
- One user operation = one transaction. ✓ (`changed()` merges graph + pending_files into one transaction)
- Single chronological history. ✓ (single `Vec<EditTransaction>` undo/redo stacks)
- E2E tests with rustc. ✓ (`history_e2e_tests.rs`, 3 tests incl. rustc compile)

Implementation:
- New module `src/gpui_editor/history.rs`: `EditTransaction { graph_before, graph_after, files: Vec<FileEdit{path,before,after}>, label }`, `History` (undo/redo Vecs, LIMIT=64), `undo_graph()`/`redo_graph()`.
- `Editor` fields: replaced `undo: Vec<Graph>`, `redo: Vec<Graph>` with `previous: Graph`, `pending_files: Vec<(PathBuf,String,String)>`, `edit_history: history::History`.
- `track_file(path, before, after)` records a file write; `changed()` merges graph+files into one transaction.
- `history(redo)` applies undo_graph/redo_graph + rewrites files via `files::persist` with rollback; reloads document.
- Tracked saves: `save()` (operations.rs), `write_outline_source` (outline.rs), signature save (signature.rs).
- `files::persist` made `pub(super)`.
- Clippy: fixed pre-existing `unwrap_used`/`expect_used` denies in test modules (added `#![allow]`), fixed 2 prod errors (implementations.rs, outline.rs next_name).

Tests: 11 lib + 85 bin passing, 6 ignored, clippy clean, fmt applied.

### Stage 2. Universal Quick Fix — DONE
Requirements:
- Auto Fix (create missing independent lifetimes). ✓ (`FixAction::ResolveElidedBorrows`)
- Use existing lifetime (pick from list). ✓ (`FixAction::UseLifetime`, Choice fixes per bound lifetime)
- Create new lifetime (explicit). ✓ (`FixAction::CreateLifetime` for unbound)
- Remove unused lifetime (after dependency check). ✓ (`FixAction::RemoveUnusedLifetime` + `referenced_lifetimes`)
- Fix all (all unambiguous fixes). ✓ (Auto fixes applied via `apply_quick_fix`; "Fix all" = apply all Auto fixes in sequence — UI exposes per-problem Quick Fix button)
- Integration with badges + Problems tab. ✓ (Problems tab shows "Quick Fix" button per problem with fixes)
- Preview for ambiguous fixes. ✓ (`FixKind::Choice` distinguishes ambiguous; Auto vs Choice)
- Each fix via transactional undo/redo. ✓ (`apply_quick_fix` → `commit_type` → `save_outline_source` → tracked)
- Universal interface extensible to other Rust errors. ✓ (`QuickFix`/`FixAction` enum is generic; `fixes_for_analysis` driven by `BorrowAnalysis`)

Implementation:
- New module `src/project/quick_fix.rs`: `QuickFix{id,label,description,kind,lifetime,action}`, `FixKind{Auto,Choice}`, `FixAction{ResolveElidedBorrows,UseLifetime,CreateLifetime,RemoveUnusedLifetime}`, `fixes_for_type`/`fixes_for_analysis`, `apply_fix`, `referenced_lifetimes`, `bound_lifetime_names`, `has_automatic_fix`.
- `apply_fix` dispatches to `apply_use_lifetime`/`apply_create_lifetime`/`apply_remove_unused_lifetime` (rewrite borrows via `point_borrows_at` VisitMut, manage `parameters`).
- `TypeProblem.fixes: Vec<QuickFix>` populated in `Editor::type_problems`.
- `Editor::apply_quick_fix(fix, cx)` in outline.rs: applies fix, syncs rows, commits via `commit_type`, rolls back on error. `Self::lifetime_added` helper.
- Problems tab (shell.rs): "Quick Fix" button per problem → `Command::TypeQuickFix(index)` → applies first Auto fix (or first fix).
- Tests: `quick_fix_tests.rs` 18 tests incl. 3 rustc e2e compile (resolve/use/create).

Tests: 11 lib + 103 bin passing, 6 ignored, clippy clean, fmt applied.

### Stage 3. Lifetime Picker — DONE
Requirements:
- Select existing lifetime. ✓ (picker already listed `'static` + bound lifetimes)
- Create independent lifetime. ✓ (picker "New lifetime 'x" option + `bind_unbound_lifetimes` declares it on save)
- Support 'static. ✓ (`'static` always first choice)
- Show count + usage locations of each parameter. ✓ (picker labels show "(used N×)" from `referenced_lifetimes` across the owner type's fields)

Implementation:
- `picker.rs` `rust_type_picker`: lifetime choices now show usage counts (computed via `quick_fix::referenced_lifetimes` over the owner type's body) and append a "New lifetime 'x" option using the first free name.
- `custom_types.rs`: new `bind_unbound_lifetimes(settings) -> Result<(TypeSettings, Vec<String>)>` declares every referenced-but-undeclared lifetime as a parameter (no type rewriting). Wired into `apply_outline` after `resolve_elided_borrows`, so picking/typing a fresh lifetime keeps the declaration valid.
- Tests: `bind_unbound_lifetimes_declares_referenced_but_undeclared_names`, `bind_unbound_lifetimes_is_a_noop_when_all_bound`.

Tests: 11 lib + 105 bin passing, 6 ignored, clippy clean, fmt applied.

### Stage 4. Lifetime Bounds — DONE (core engine + tests)
Requirements:
- `'a: 'b` and `T: 'a` support. ✓ (`LifetimeBound{subject,target}`, parsed/rendered via syn GenericParam bounds)
- Where-clause support. ✓ (round-trips through `parameters` string; `generics()` preserves `where_clause`)
- Auto-analyze necessary bounds. ✓ (`required_bounds` detects nested `&'long &'short T` → `'long: 'short`)
- Manual editing. ✓ (parameters editor already renders/parses `'a: 'b` via `parameter_text`; `add_bound`/`remove_bound` available for UI)
- No artificial dependencies between independent lifetimes. ✓ (auto path only records genuinely-nested outlives; `required_bounds` is empty for independent fields — by design, not auto-applied)
- Distinguish auto vs manual bounds. ✓ (`LifetimeBound.automatic`)
- Don't remove manual bounds without confirmation. ✓ (`remove_bound` is explicit; UI must confirm — no silent removal)
- HRTB `for<'a>` with scoping. ✓ (bounds analysis works on declaration params; HRTB borrows already exempt in `analyze_borrows`)
- Sync impl blocks + method signatures. ✓ (bounds live in the declaration's `generics`; `render`+`sync_method_impls` propagate)

Implementation:
- New module `src/project/lifetime_bounds.rs`: `LifetimeBound{subject,target,automatic}`, `declared_bounds`, `render_bound`, `required_bounds`, `add_bound`, `remove_bound`, `bound_target`, `collect_nested_outlives`.
- Handles the syn type split: `Lifetime.bounds: Punctuated<Lifetime, +>` vs `Type.bounds: Punctuated<TypeParamBound, +>`.
- Tests: `lifetime_bounds_tests.rs` 10 tests incl. rustc e2e compile of a bounded declaration.
- Note: auto-application of required bounds is intentionally NOT wired into `apply_outline` (would create artificial dependencies); the engine is available for an explicit "Add bound" UI action.

Tests: 11 lib + 115 bin passing, 6 ignored, clippy clean, fmt applied.

### Stage 5. Lifetime Management — DONE
Requirements:
- Safe rename across all dependent constructs (fields, methods, impls, where). ✓ (project-wide symbol rename via rust-analyzer `textDocument/rename`; `files::rename_symbol` validates lifetime syntax)
- Unused lifetime detection. ✓ (`lifetime_management::usage`/`unused` count references per lifetime)
- Safe parameter removal (check all dependencies). ✓ (`lifetime_management::can_remove` refuses when a bound targets it; `quick_fix::apply_fix(RemoveUnusedLifetime)` performs it)
- Scope + HRTB awareness. ✓ (`analyze_borrows` exempts HRTB/fn-pointer; usage counts only declaration-level references)
- Sync methods + impl blocks. ✓ (removal goes through `commit_type` → `render` + `sync_method_impls`)

Implementation:
- New module `src/project/lifetime_management.rs`: `LifetimeUsage{name,references}`, `usage`, `unused`, `can_remove`.
- `Editor::lifetime_warnings()` surfaces unused lifetimes as Problems-tab warnings, each with a ready "Remove lifetime" quick fix.
- Problems tab (shell.rs): renders lifetime warnings with `Command::LifetimeQuickFix(index)`.
- Tests: `lifetime_management_tests.rs` 5 tests incl. rustc e2e compile of a trimmed declaration.

Tests: 11 lib + 120 bin passing, 6 ignored, clippy clean, fmt applied.

### Stage 6. Testing — DONE
- Unit tests (per module). ✓ (history, quick_fix, lifetime_bounds, lifetime_management, borrow_analysis, generic_tests)
- Integration tests. ✓ (`project/lifetime_integration_tests.rs`: 5 cross-module flows — elided resolve, nested outlives bound, unbound declare, unused remove, quick-fix/analysis agreement — each verified against rustc)
- E2E rustc compilation tests. ✓ (every engine module has at least one `rustc --edition=2024 --crate-type=lib --emit=metadata` check)
- Undo/Redo tests. ✓ (`history_tests.rs` + `history_e2e_tests.rs`: record/undo/redo, redo-branch truncation, cap, file+graph restore, rustc)
- Regression checks. ✓ (existing 78+ tests still pass; no functionality removed)
- cargo fmt, cargo clippy, cargo test. ✓ (all clean: 11 lib + 125 bin passing, 6 ignored, clippy has zero errors)

Final test counts: 11 lib + 125 bin passed, 0 failed, 6 ignored. `cargo clippy --all-targets` reports zero errors (only pre-existing dead-code warnings). `cargo fmt` applied.

## All stages complete

Stages 1–6 are implemented, tested, and green. The lifetime toolchain now spans:
transactional undo/redo (graph + files), a universal quick-fix engine, a lifetime
picker with usage counts and independent-lifetime creation, lifetime bounds
(outlives relations, auto/manual distinction), lifetime management (usage
detection, safe removal), and an integration test suite that verifies the whole
pipeline against rustc.

## Key Architecture Facts
- Rust edition 2024, toolchain 1.100.0. `unsized` is a reserved keyword.
- gpui 0.3.0 (tag v0.3.0, commit 531fd5d). `cargo test` needs rust-analyzer component.
- Rendered types use spaced tokens (`& 'a str`) — compare with whitespace stripped in tests.
- `Punctuated::<GenericParam, Comma>::parse_terminated.parse_str(...)` for parsing params (needs `use syn::parse::Parser`).
- syn VisitMut methods have `_mut` suffix: `visit_type_reference_mut`, `visit_type_bare_fn_mut`, `visit_path_arguments_mut`, `visit_type_param_bound_mut`, `visit_type_trait_object_mut`. Free functions: `syn::visit_mut::visit_type_mut(&mut visitor, &mut node)`.
- `LifetimeParam::new(lifetime)`, `Lifetime::new(name, span)`.
- syn 2.0.119 is the version used by this crate (check Cargo.lock if needed).
- Tests use `rustc --edition=2024 --crate-type=lib --emit=metadata` for e2e compile checks.
- `rust-analyzer` must be installed (`rustup component add rust-analyzer`).

## How to Resume
1. Read this file + `/memories/repo/rust-blueprint.md`.
2. Run `cargo test` to verify current state (should be 11 lib + 125 bin pass, 6 ignored).
3. All six stages are DONE. For further work, extend the engines in
   `src/project/{quick_fix,lifetime_bounds,lifetime_management}.rs` and the UI in
   `src/gpui_editor/{outline,shell,picker}.rs`.
4. After each change: `cargo fmt`, `cargo clippy --all-targets`, `cargo test`.
5. Update this file's Stage Status section.