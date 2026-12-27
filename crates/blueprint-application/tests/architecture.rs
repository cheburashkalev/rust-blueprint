//! Architectural guard: app code may describe actions but must not open files
//! or spawn native tools. Explicit test fixtures are outside that runtime boundary.
use anyhow::{Context as _, Result};
use std::path::{Path, PathBuf};
use syn::{Attribute, ImplItem, Item, Meta, UseTree, parse::Parser, visit::Visit};

fn test_only(meta: &Meta) -> bool {
    match meta {
        Meta::Path(path) => path.is_ident("test"),
        Meta::NameValue(x) if x.path.is_ident("feature") => {
            matches!(&x.value, syn::Expr::Lit(expr)
                if matches!(&expr.lit, syn::Lit::Str(s) if s.value() == "test-support"))
        }
        Meta::List(x) if x.path.is_ident("all") || x.path.is_ident("any") => {
            let Ok(parts) = syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated
                .parse2(x.tokens.clone())
            else { return false };
            if x.path.is_ident("all") {
                parts.iter().any(test_only)
            } else {
                !parts.is_empty() && parts.iter().all(test_only)
            }
        }
        _ => false,
    }
}

fn test_gate(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| a.path().is_ident("test") || (a.path().is_ident("cfg") && a.parse_args::<Meta>().is_ok_and(|m| test_only(&m))))
}

fn item_attrs(item: &Item) -> &[Attribute] {
    match item {
        Item::Const(x) => &x.attrs,
        Item::Enum(x) => &x.attrs,
        Item::Fn(x) => &x.attrs,
        Item::Impl(x) => &x.attrs,
        Item::Mod(x) => &x.attrs,
        Item::Static(x) => &x.attrs,
        Item::Struct(x) => &x.attrs,
        Item::Trait(x) => &x.attrs,
        Item::Type(x) => &x.attrs,
        Item::Use(x) => &x.attrs,
        _ => &[],
    }
}

fn forbidden(segments: &[String]) -> bool {
    let starts = |prefix: &[&str]| segments.iter().map(String::as_str).zip(prefix.iter().copied())
        .all(|(a,b)| a == b) && segments.len() >= prefix.len();
    starts(&["std", "fs"]) || starts(&["fs"])
        || starts(&["std", "process", "Command"]) || starts(&["std", "process", "Child"])
        || starts(&["Command", "new"]) || starts(&["std", "net", "TcpStream"])
}

#[derive(Default)]
struct Audit {
    violations: Vec<String>,
}

impl Audit {
    fn check_use(&mut self, path: &mut Vec<String>, tree: &UseTree) {
        match tree {
            UseTree::Path(part) => {
                path.push(part.ident.to_string());
                self.check_use(path, &part.tree);
                path.pop();
            }
            UseTree::Name(part) => {
                path.push(part.ident.to_string());
                self.check_path(path);
                path.pop();
            }
            UseTree::Rename(part) => {
                path.push(part.ident.to_string());
                self.check_path(path);
                path.pop();
            }
            UseTree::Group(group) => {
                for item in &group.items { self.check_use(path, item); }
            }
            UseTree::Glob(_) => self.check_path(path),
        }
    }

    fn check_path(&mut self, path: &[String]) {
        if forbidden(path) { self.violations.push(path.join("::")); }
    }
}

impl<'ast> Visit<'ast> for Audit {
    fn visit_item(&mut self, item: &'ast Item) {
        if !test_gate(item_attrs(item)) { syn::visit::visit_item(self, item); }
    }

    fn visit_impl_item(&mut self, item: &'ast ImplItem) {
        let attrs: &[Attribute] = match item {
            ImplItem::Const(x) => &x.attrs,
            ImplItem::Fn(x) => &x.attrs,
            ImplItem::Type(x) => &x.attrs,
            _ => &[],
        };
        if !test_gate(attrs) { syn::visit::visit_impl_item(self, item); }
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        self.check_use(&mut Vec::new(), &item.tree);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        self.check_path(&path.segments.iter().map(|segment| segment.ident.to_string()).collect::<Vec<_>>());
        syn::visit::visit_path(self, path);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        let method = call.method.to_string();
        // Path methods inspect the host; a DocumentStore capability takes an
        // explicit path argument and is intentionally allowed.
        if call.args.is_empty() && matches!(method.as_str(),
            "canonicalize" | "metadata" | "symlink_metadata" | "try_exists" | "is_file" | "is_dir" | "read_link")
        {
            self.violations.push(format!(".{method}()"));
        }
        syn::visit::visit_expr_method_call(self, call);
    }
}

fn read_sources(directory: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for item in std::fs::read_dir(directory)? {
        let path = item?.path();
        if path.is_dir() {
            read_sources(&path, out)?;
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

#[test]
fn application_runtime_has_no_direct_file_or_process_operations() -> Result<()> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut paths = Vec::new();
    read_sources(&source, &mut paths)?;
    paths.sort();
    let mut found = Vec::new();
    for path in paths {
        let name = path.file_name().and_then(|x| x.to_str()).unwrap_or_default();
        if name.ends_with("_tests.rs") || name == "tests.rs" || name == "trace_runtime.rs" {
            // trace_runtime.rs is emitted into the user's compiled project,
            // not linked as a module by blueprint-application.
            continue;
        }
        let code = std::fs::read_to_string(&path)?;
        let parsed = syn::parse_file(&code).with_context(|| format!("Parsing {}", path.display()))?;
        let mut audit = Audit::default();
        audit.visit_file(&parsed);
        found.extend(audit.violations.into_iter().map(|op| {
            format!("{}: {op}", path.strip_prefix(&source).unwrap_or(&path).display())
        }));
    }
    assert!(found.is_empty(), "Runtime operations must use adapter ports:\n{}", found.join("\n"));
    Ok(())
}

#[test]
fn session_keeps_the_graph_and_undo_state_private() -> Result<()> {
    let source = syn::parse_file(include_str!("../src/session.rs"))?;
    let session = source.items.iter().find_map(|item| match item {
        Item::Struct(item) if item.ident == "EditorSession" => Some(item),
        _ => None,
    }).context("EditorSession")?;
    for field in &session.fields {
        if let Some(name) = &field.ident
            && matches!(name.to_string().as_str(), "graph" | "previous" | "baseline" | "edit_history" | "graph_histories")
        {
            assert!(!matches!(field.vis, syn::Visibility::Public(_)), "Direct access to {name} bypasses session commands");
        }
    }
    for item in &source.items {
        let Item::Impl(block) = item else { continue };
        for method in &block.items {
            let ImplItem::Fn(method) = method else { continue };
            if test_gate(&method.attrs) || !matches!(method.vis, syn::Visibility::Public(_)) {
                continue;
            }
            if let syn::ReturnType::Type(_, ty) = &method.sig.output
                && let syn::Type::Reference(reference) = ty.as_ref()
                && reference.mutability.is_some()
                && let syn::Type::Path(path) = reference.elem.as_ref()
            {
                assert!(!path.path.segments.last().is_some_and(|part| part.ident == "Graph"), "Mutable graph escape via {}", method.sig.ident);
            }
        }
    }
    Ok(())
}
