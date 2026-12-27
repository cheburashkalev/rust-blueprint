#[test]
fn migrate_return_parentheses_without_touching_comments() {
    let new = "    return (x) + (y);\n";
    assert!(super::generated_parens_only(&format!("fn f() {{ {} }}", new.replace("return (x) + (y);", "return ((x) + (y));")), &format!("fn f() {{ {new} }}")));
    assert!(!super::generated_parens_only("fn f() { return ((x) + (y)); // keep\n}", &format!("fn f() {{ {new} }}")));
    assert!(!super::generated_parens_only("fn f() { return ((x) - (y)); }", &format!("fn f() {{ {new} }}")));
}

#[test]
fn generated_parentheses_migration_preserves_grouping_comments_and_literals() {
    use super::generated_parens_only;
    assert!(generated_parens_only(
        "fn main() { x = (a - (b - c)); while (!(done)) {} }",
        "fn main() { x = a - (b - c); while !(done) {} }",
    ));
    for (before, after) in [
        ("fn main() { x = a - (b - c); }", "fn main() { x = a - b - c; }"),
        ("fn main() { x = (a); /* (comment) */ }", "fn main() { x = a; /* comment */ }"),
        (r#"fn main() { x = ("(text)"); }"#, r#"fn main() { x = "text"; }"#),
        ("fn main() { x = (a); }", "fn main() { x = b; }"),
    ] {
        assert!(!generated_parens_only(before, after), "{before} -> {after}");
    }
}
