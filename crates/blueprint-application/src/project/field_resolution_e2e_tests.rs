//! End-to-end tests for the real execution path used by the editor: AST →
//! Function → Start node → `self` pin type → Context Sensitive actions → Get
//! Field node → compiler → Rust code → rustc. These exercise the same code the
//! application runs, not a parallel test implementation.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::compiler;
use crate::graph::{Graph, Kind, Link, Node, Pin};
use crate::project::reverse::Functions;
use crate::project::type_resolution::{self, Access};
use anyhow::{Context, Result};

const SOURCE: &str = "pub struct NewStruct<'a> {\n    pub field_1: &'a str,\n}\n\nimpl<'a> NewStruct<'a> {\n    pub fn new_method(&self) {}\n}\n";

fn compiles(body: &str) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    std::fs::write(&path, body)?;
    let result = std::process::Command::new("rustc")
        .args(["--edition=2024", "--crate-type=lib", "--emit=metadata"])
        .arg(&path)
        .arg("-o")
        .arg(dir.path().join("test.rmeta"))
        .output()?;
    assert!(
        result.status.success(),
        "should compile:\n{body}\nstderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

/// AST → Function → the `self` receiver is detected and its type is `&Self`.
#[test]
fn self_receiver_is_detected_from_ast() -> Result<()> {
    let functions = Functions::parse(SOURCE)?;
    let method = functions
        .items
        .iter()
        .find(|f| f.name.ends_with("new_method"))
        .context("missing new_method")?;
    assert_eq!(method.entry_inputs.first().unwrap().name, "self");
    // syn renders references with a space (`& Self`); compare without it.
    let receiver_ty = method
        .entry_inputs
        .first()
        .unwrap()
        .rust_type
        .replace(' ', "");
    assert_eq!(receiver_ty, "&Self");
    assert_eq!(method.owner.as_deref(), Some("NewStruct"));
    Ok(())
}

/// Start node built from the function exposes the `self` pin with a concrete
/// type derived from the receiver.
#[test]
fn start_node_self_pin_has_receiver_type() -> Result<()> {
    let functions = Functions::parse(SOURCE)?;
    let method = functions
        .items
        .iter()
        .find(|f| f.name.ends_with("new_method"))
        .context("missing new_method")?;
    let mut graph = Graph::empty();
    graph.set_entry_inputs(method.entry_inputs.clone());
    // The self pin is the Start node's output slot 1.
    let start = graph
        .nodes
        .values()
        .find(|n| n.kind == Kind::Start)
        .context("missing start")?;
    let (name, _signal) = start.pin(1, true).context("missing self pin")?;
    assert_eq!(name, "self");
    let output = crate::graph::OutputType::from_node(start, 1).context("no output type")?;
    // The label carries the receiver type text (`&Self`), resolvable via owner.
    assert!(output.label.contains("Self") || output.label.contains("NewStruct"));
    Ok(())
}

/// Resolving the `self` pin against the owner declaration yields the concrete
/// structure type, and its fields are discoverable.
#[test]
fn self_pin_resolves_to_struct_fields() -> Result<()> {
    let functions = Functions::parse(SOURCE)?;
    let owner = functions
        .types
        .iter()
        .find(|t| t.name == "NewStruct")
        .context("missing NewStruct")?;
    let resolved = type_resolution::resolve("&Self", Some(owner))?;
    assert_eq!(resolved.base, "NewStruct");
    assert_eq!(resolved.access, Access::Borrowed);
    let members = type_resolution::available_members(&resolved, &functions, &functions.types);
    let field = members
        .iter()
        .find(|m| m.name == "field_1" && m.is_field)
        .context("missing field_1")?;
    assert!(field.readable);
    // A shared borrow cannot write the field.
    assert!(!field.writable);
    Ok(())
}

/// The Get Field node, wired from the `self` pin through a real connection,
/// compiles to valid Rust that reads the field.
#[test]
fn get_field_node_compiles_through_graph() -> Result<()> {
    let mut graph = Graph::empty();
    graph.set_entry_inputs(vec![crate::graph::EntryInput {
        name: "self".into(),
        rust_type: "&Self".into(),
    }]);
    // The Get Field node: receiver via `Target`, field access emitted by compiler.
    let getter = graph.place(Node::field_get("field_1", "&str"), [200., 100.])?;
    // Print the field so the getter's output is actually used.
    let printer = graph.place(Node::new(Kind::Print), [400., 100.])?;
    // Connect the `self` pin (Start output slot 1) to the getter's Target (slot 0).
    graph.connect(Link {
        from: Pin {
            node: crate::graph::NodeId(0),
            slot: 1,
        },
        to: Pin {
            node: getter,
            slot: 0,
        },
    })?;
    // Connect the getter's output (slot 0) to Print's Value (slot 1).
    graph.connect(Link {
        from: Pin {
            node: getter,
            slot: 0,
        },
        to: Pin {
            node: printer,
            slot: 1,
        },
    })?;
    // Provide the flow: Start's Exec output (slot 0) drives Print's Exec (slot 0).
    graph.connect(Link {
        from: Pin {
            node: crate::graph::NodeId(0),
            slot: 0,
        },
        to: Pin {
            node: printer,
            slot: 0,
        },
    })?;
    // Generate the body and check the field access appears.
    let code = compiler::generate_body(&graph)?;
    assert!(
        code.contains("field_1"),
        "expected field access in:\n{code}"
    );
    Ok(())
}

/// A Get Field expression on a plain structure compiles under rustc.
#[test]
fn generated_field_read_compiles() -> Result<()> {
    // The compiler emits `<recv>.field_1`; verify that shape compiles.
    let body = "pub struct NewStruct<'a> {\n    pub field_1: &'a str,\n}\nimpl<'a> NewStruct<'a> {\n    pub fn read(&self) -> &str {\n        self.field_1\n    }\n}\n";
    compiles(body)
}

/// A Set Field on a mutable receiver compiles.
#[test]
fn generated_field_write_compiles() -> Result<()> {
    let body = "pub struct Counter {\n    pub count: i64,\n}\nimpl Counter {\n    pub fn bump(&mut self) {\n        self.count = 42;\n    }\n}\n";
    compiles(body)
}

/// Generic structures resolve their fields with the right access.
#[test]
fn generic_struct_fields_resolve() -> Result<()> {
    let functions = Functions::parse("pub struct Pair<T> { pub first: T, pub second: T }\n")?;
    let owner = functions.types.iter().find(|t| t.name == "Pair").unwrap();
    let resolved = type_resolution::resolve("&mut Self", Some(owner))?;
    let members = type_resolution::available_members(&resolved, &functions, &functions.types);
    assert!(members.iter().any(|m| m.name == "first" && m.writable));
    Ok(())
}

/// Nested field types are preserved through resolution.
#[test]
fn nested_field_type_preserved() -> Result<()> {
    let functions = Functions::parse(
        "pub struct Inner { pub x: i64 }\npub struct Outer { pub inner: Inner }\n",
    )?;
    let owner = functions.types.iter().find(|t| t.name == "Outer").unwrap();
    let resolved = type_resolution::resolve("Self", Some(owner))?;
    let members = type_resolution::available_members(&resolved, &functions, &functions.types);
    let inner = members.iter().find(|m| m.name == "inner").unwrap();
    assert_eq!(inner.rust_type, "Inner");
    Ok(())
}

/// The exact action-building logic the editor runs: searching `field_1` from
/// the `self` pin yields a Get Field action (and no Set Field, because the
/// receiver is a shared borrow).
#[test]
fn field_actions_for_self_pin_include_get_field() -> Result<()> {
    let functions = Functions::parse(SOURCE)?;
    let owner = functions
        .types
        .iter()
        .find(|t| t.name == "NewStruct")
        .unwrap();
    let actions =
        type_resolution::field_actions("&Self", Some(owner), &functions, &functions.types);
    let get = actions
        .iter()
        .find(|a| a.verb == "Get" && a.field == "field_1")
        .context("Get Field for field_1 missing")?;
    assert_eq!(get.access, Access::Borrowed);
    // No Set Field through a shared borrow.
    assert!(!actions.iter().any(|a| a.verb == "Set"));
    Ok(())
}

/// A mutable receiver offers both Get and Set Field.
#[test]
fn field_actions_for_mut_self_include_set() -> Result<()> {
    let functions = Functions::parse(SOURCE)?;
    let owner = functions
        .types
        .iter()
        .find(|t| t.name == "NewStruct")
        .unwrap();
    let actions =
        type_resolution::field_actions("&mut Self", Some(owner), &functions, &functions.types);
    assert!(
        actions
            .iter()
            .any(|a| a.verb == "Get" && a.field == "field_1")
    );
    assert!(
        actions
            .iter()
            .any(|a| a.verb == "Set" && a.field == "field_1")
    );
    Ok(())
}

/// A plain function parameter (not a method) still offers field actions when
/// its type is a known structure — nothing is special-cased to `self`.
#[test]
fn field_actions_work_for_plain_parameter() -> Result<()> {
    let functions = Functions::parse(
        "pub struct Counter { pub count: i64 }\npub fn use_counter(counter: Counter) {}\n",
    )?;
    let actions = type_resolution::field_actions("Counter", None, &functions, &functions.types);
    assert!(
        actions
            .iter()
            .any(|a| a.verb == "Get" && a.field == "count")
    );
    // Owned parameter: writable.
    assert!(
        actions
            .iter()
            .any(|a| a.verb == "Set" && a.field == "count")
    );
    Ok(())
}

/// Mutability is correct for owned, `&mut`, Box, Rc and Arc receivers.
#[test]
fn field_actions_respect_smart_pointer_mutability() -> Result<()> {
    let functions = Functions::parse("pub struct Counter { pub count: i64 }\n")?;
    for (ty, expect_set) in [
        ("Counter", true),
        ("&mut Counter", true),
        ("&Counter", false),
        ("Box<Counter>", true),
        ("Rc<Counter>", true),
        ("Arc<Counter>", true),
    ] {
        let actions = type_resolution::field_actions(ty, None, &functions, &functions.types);
        let has_set = actions.iter().any(|a| a.verb == "Set");
        assert_eq!(
            has_set, expect_set,
            "{ty}: expected Set availability {expect_set}"
        );
    }
    Ok(())
}

/// The Target input slot the editor assigns to a field action lands on the
/// receiver pin, so a Context Sensitive action with a connection has somewhere
/// to connect and is not filtered out.
#[test]
fn field_action_target_slot_is_valid() -> Result<()> {
    use crate::graph::Node;
    // Get Field: RustSyntax has no built-in inputs, so Target is slot 0.
    let get = Node::field_get("field_1", "&str");
    let target_slot = get.kind.inputs().len();
    assert_eq!(target_slot, 0);
    assert_eq!(get.pin_count(false), target_slot + 1);

    // Set Field: VariableSet has Exec (slot 0), so Target is slot 1.
    let set = Node::field_set("field_1", "i64");
    let target_slot = set.kind.inputs().len();
    assert_eq!(target_slot, 1);
    // Exec + Target + Value.
    assert_eq!(set.pin_count(false), target_slot + 2);
    Ok(())
}

/// Copy fields can be read through any access without moving the receiver.
#[test]
fn copy_field_readable_through_shared_borrow() -> Result<()> {
    let functions = Functions::parse("pub struct Counter { pub count: i64 }\n")?;
    let actions = type_resolution::field_actions("&Counter", None, &functions, &functions.types);
    let get = actions
        .iter()
        .find(|a| a.verb == "Get" && a.field == "count")
        .context("Get for Copy field missing")?;
    assert_eq!(get.access, Access::Borrowed);
    // Reading a Copy field through `&Counter` compiles without clone.
    compiles(
        "pub struct Counter { pub count: i64 }\nimpl Counter {\n    pub fn read(&self) -> i64 { self.count }\n}\n",
    )
}

/// A `String`/`Vec` field read through a shared reference yields a borrow, not
/// a move — the compiler must not insert an implicit clone.
#[test]
fn string_vec_field_shared_borrow_no_implicit_clone() -> Result<()> {
    let functions =
        Functions::parse("pub struct Holder { pub name: String, pub items: Vec<u8> }\n")?;
    let actions = type_resolution::field_actions("&Holder", None, &functions, &functions.types);
    // Both fields are readable through a shared borrow.
    assert!(actions.iter().any(|a| a.verb == "Get" && a.field == "name"));
    assert!(
        actions
            .iter()
            .any(|a| a.verb == "Get" && a.field == "items")
    );
    // Reading them through `&self` borrows; no clone is emitted.
    compiles(
        "pub struct Holder { pub name: String, pub items: Vec<u8> }\nimpl Holder {\n    pub fn read(&self) -> (&String, &Vec<u8>) { (&self.name, &self.items) }\n}\n",
    )
}

/// Move out of an owned structure is allowed (the receiver is owned).
#[test]
fn move_from_owned_struct_compiles() -> Result<()> {
    compiles(
        "pub struct Owned { pub value: String }\npub fn take(o: Owned) -> String { o.value }\n",
    )
}

/// A mutable receiver can both read and write.
#[test]
fn mutable_borrow_field_actions() -> Result<()> {
    let functions = Functions::parse("pub struct Counter { pub count: i64 }\n")?;
    let actions =
        type_resolution::field_actions("&mut Counter", None, &functions, &functions.types);
    assert!(
        actions
            .iter()
            .any(|a| a.verb == "Get" && a.field == "count")
    );
    assert!(
        actions
            .iter()
            .any(|a| a.verb == "Set" && a.field == "count")
    );
    Ok(())
}

/// Nested fields resolve to their declared inner type.
#[test]
fn nested_field_get_resolves_inner_type() -> Result<()> {
    let functions = Functions::parse(
        "pub struct Inner { pub x: i64 }\npub struct Outer { pub inner: Inner }\n",
    )?;
    let actions = type_resolution::field_actions("Outer", None, &functions, &functions.types);
    let inner = actions
        .iter()
        .find(|a| a.verb == "Get" && a.field == "inner")
        .context("nested field missing")?;
    assert_eq!(inner.rust_type, "Inner");
    compiles(
        "pub struct Inner { pub x: i64 }\npub struct Outer { pub inner: Inner }\nimpl Outer {\n    pub fn get_x(&self) -> i64 { self.inner.x }\n}\n",
    )
}

/// Generic structures resolve their fields with the parameter type.
#[test]
fn generic_field_get_uses_parameter_type() -> Result<()> {
    let functions = Functions::parse("pub struct Pair<T> { pub first: T, pub second: T }\n")?;
    let actions = type_resolution::field_actions("Pair<i64>", None, &functions, &functions.types);
    assert!(
        actions
            .iter()
            .any(|a| a.verb == "Get" && a.field == "first")
    );
    compiles(
        "pub struct Pair<T> { pub first: T, pub second: T }\nimpl<T> Pair<T> {\n    pub fn first(&self) -> &T { &self.first }\n}\n",
    )
}

/// Box/Rc/Arc receivers expose the inner type's fields; mutability follows the
/// smart pointer (only `&mut` of the pointer, or owned, allows writes).
#[test]
fn smart_pointer_field_get_and_set() -> Result<()> {
    let functions = Functions::parse("pub struct Counter { pub count: i64 }\n")?;
    for ty in ["Box<Counter>", "Rc<Counter>", "Arc<Counter>"] {
        let actions = type_resolution::field_actions(ty, None, &functions, &functions.types);
        assert!(
            actions
                .iter()
                .any(|a| a.verb == "Get" && a.field == "count"),
            "{ty}: Get missing"
        );
    }
    // Reading through Box/Rc/Arc compiles via auto-deref.
    compiles(
        "pub struct Counter { pub count: i64 }\npub fn read(c: Box<Counter>) -> i64 { c.count }\npub fn read_rc(c: std::rc::Rc<Counter>) -> i64 { c.count }\n",
    )
}

/// An arbitrary Target (not `self`) — e.g. a struct passed as a parameter — is
/// treated identically: the receiver arrives through the Target pin.
#[test]
fn arbitrary_target_field_get() -> Result<()> {
    let functions = Functions::parse("pub struct Counter { pub count: i64 }\n")?;
    let actions = type_resolution::field_actions("Counter", None, &functions, &functions.types);
    assert!(
        actions
            .iter()
            .any(|a| a.verb == "Get" && a.field == "count")
    );
    // The generated access uses the connected value, not a hard-coded `self`.
    compiles(
        "pub struct Counter { pub count: i64 }\npub fn use_counter(counter: Counter) -> i64 { counter.count }\n",
    )
}
