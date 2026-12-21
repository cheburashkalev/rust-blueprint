# Visual template examples

These examples show reusable Rust control flow inside the IDE. They operate on ordinary Rust values and functions.

## Check an `Option` before use

Use a Rust statement node for the check and connect it to the following work:

```rust
let Some(value) = candidate else { return; };
println!("{value}");
```

The caller provides `candidate` in its local scope. If it is `None`, the enclosing function returns before using `value`. Local bindings are renamed per expansion, including the captured `{value}` format argument. In functions that return a value, replace `return;` with the appropriate early result, such as `return Err(error);`.

## Traverse until the first match

Build a template from a `for` loop, a branch, an assignment, and a `break` node:

```rust
for item in values {
    if item >= target {
        found = Some(item);
        break;
    }
}
```

The loop's completion output is the template's execution output. A caller can declare `values`, `target`, and `found` before the template, then check `found` after it. The `bp124_collection_template_stops_at_the_first_matching_item` test runs the expanded graph with `[1, 2, 3]` and `target = 2`; the assertion passes only when the loop stops at the first match.

## Follow a diagnostic to its template

Compiler spans map back to the expanded graph node. Selecting the diagnostic focuses that instance; its caption and node issue include the template name and revision, `.rust-blueprint/visual-macros.json`, and the original definition node ID. Generated trait-contract checks point to the template root node. `bp124_option_template_checks_before_using_the_value` verifies this mapping.

The library stores the original graph node IDs alongside each expansion's remapped node IDs, so copy, paste, and revision updates retain the definition location.
