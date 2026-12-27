use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    ops::Range,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::graph::NodeId;

/// Identifies one trace build. Runtime events from another build cannot be
/// resolved against this build's source map.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct BuildId(#[serde(with = "build_id_serde")] u128);

impl BuildId {
    pub fn fresh() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .min(u64::MAX as u128) as u64;
        let process = std::process::id() as u128;
        Self(
            ((nanos as u128) << 64)
                | ((process & u32::MAX as u128) << 32)
                | (sequence & u32::MAX as u64) as u128,
        )
    }
}

impl fmt::Display for BuildId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:032x}", self.0)
    }
}

mod build_id_serde {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(value: &u128, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&format!("{value:032x}"))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<u128, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        u128::from_str_radix(&value, 16).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TraceNode {
    pub id: NodeId,
    /// UTF-8 byte offsets in the original Rust source file.
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TraceFunction {
    /// Package-qualified function identity, stable within this build map.
    pub id: String,
    pub name: String,
    pub source_path: PathBuf,
    /// UTF-8 byte offsets covering the function item in its source file.
    pub source_range: Range<usize>,
    pub nodes: Vec<TraceNode>,
}

/// A graph pin value to snapshot when its node finishes executing.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TraceWatch {
    pub function_id: String,
    pub node_id: NodeId,
    pub name: String,
    pub expression: String,
    #[serde(default)]
    pub trace_only: bool,
    #[serde(default)]
    pub output: bool,
    #[serde(default)]
    pub type_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TraceMap {
    pub build_id: BuildId,
    /// Plain variable reads still have trace spans and explicit breakpoints.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variable_reads: BTreeMap<String, BTreeSet<NodeId>>,
    pub functions: Vec<TraceFunction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub watches: Vec<TraceWatch>,
}

fn stable_identity_source_edits(
    code: &str,
    trace_map: &TraceMap,
    stable_types: &BTreeSet<String>,
) -> Vec<(Range<usize>, String)> {
    use syn::visit::Visit;

    if stable_types.is_empty() {
        return Vec::new();
    }
    let Ok(file) = syn::parse_file(code) else {
        return Vec::new();
    };
    let runtime = runtime_path(trace_map.build_id);

    fn derives_serde(attrs: &[syn::Attribute]) -> bool {
        attrs.iter().any(|attribute| {
            attribute.path().is_ident("derive")
                && attribute
                    .parse_args_with(
                        syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
                    )
                    .is_ok_and(|paths| {
                        paths.iter().any(|path| {
                            path.segments.last().is_some_and(|segment| {
                                matches!(
                                    segment.ident.to_string().as_str(),
                                    "Serialize" | "Deserialize"
                                )
                            })
                        })
                    })
        })
    }

    struct Edits<'a> {
        stable_types: &'a BTreeSet<String>,
        runtime: &'a str,
        owners: Vec<Option<String>>,
        edits: Vec<(Range<usize>, String)>,
    }
    impl Edits<'_> {
        fn target(&self, path: &syn::Path) -> Option<String> {
            let name = path.segments.last()?.ident.to_string();
            let name = if name == "Self" {
                self.owners.last()?.as_ref()?.clone()
            } else if path.segments.len() == 1 {
                name
            } else {
                return None;
            };
            self.stable_types.contains(&name).then_some(name)
        }
    }
    impl<'ast> Visit<'ast> for Edits<'_> {
        fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
            if self.stable_types.contains(&item.ident.to_string())
                && let syn::Fields::Named(fields) = &item.fields
                && !fields.named.iter().any(|field| {
                    field
                        .ident
                        .as_ref()
                        .is_some_and(|ident| ident == "__rbp_debug_identity")
                })
            {
                let serde = if derives_serde(&item.attrs) { "#[serde(skip, default)] " } else { Default::default() };
                let offset = fields.brace_token.span.close().byte_range().start;
                let separator = if fields.named.is_empty() || fields.named.trailing_punct() {
                    " "
                } else {
                    ", "
                };
                self.edits.push((
                    offset..offset,
                    format!(
                        "{separator}#[doc(hidden)] {serde}__rbp_debug_identity: {}::DebugObjectIdentity,",
                        self.runtime
                    ),
                ));
            }
            syn::visit::visit_item_struct(self, item);
        }

        fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
            let owner = match &*item.self_ty {
                syn::Type::Path(path) => path
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string()),
                _ => None,
            };
            self.owners.push(owner);
            syn::visit::visit_item_impl(self, item);
            self.owners.pop();
        }

        fn visit_expr_struct(&mut self, expression: &'ast syn::ExprStruct) {
            if let Some(type_name) = self.target(&expression.path)
                && !expression.fields.iter().any(|field| {
                    matches!(&field.member, syn::Member::Named(ident) if ident == "__rbp_debug_identity")
                })
            {
                self.edits.push((
                    expression.brace_token.span.open().byte_range().end..expression.brace_token.span.open().byte_range().end,
                    format!(
                        " __rbp_debug_identity: {}::DebugObjectIdentity::new_for_type({:?}),",
                        self.runtime,
                        type_name
                    ),
                ));
            }
            syn::visit::visit_expr_struct(self, expression);
        }

        fn visit_pat_struct(&mut self, pattern: &'ast syn::PatStruct) {
            if self.target(&pattern.path).is_some()
                && pattern.rest.is_none()
                && !pattern.fields.iter().any(|field| {
                    matches!(&field.member, syn::Member::Named(ident) if ident == "__rbp_debug_identity")
                })
            {
                let offset = pattern.brace_token.span.close().byte_range().start;
                let separator = if pattern.fields.is_empty() || pattern.fields.trailing_punct() {
                    " "
                } else {
                    ", "
                };
                self.edits.push((offset..offset, format!("{separator}..")));
            }
            syn::visit::visit_pat_struct(self, pattern);
        }
    }

    let mut visitor = Edits {
        stable_types,
        runtime: &runtime,
        owners: Vec::new(),
        edits: Vec::new(),
    };
    visitor.visit_file(&file);
    visitor.edits
}

/// Finds named Rust structs whose traced receiver methods can carry an
/// injected identity safely across the project's temporary trace sources.
/// The caller supplies filesystem identities; this analysis never opens paths.
pub fn stable_debug_object_types(
    sources: &std::collections::BTreeMap<PathBuf, String>,
    trace_map: &TraceMap,
    path_identity: impl Fn(&Path) -> PathBuf,
) -> BTreeSet<String> {
    use syn::{spanned::Spanned, visit::Visit};

    #[derive(Clone)]
    struct Declaration {
        safe: bool,
    }

    fn derive_paths(attributes: &[syn::Attribute]) -> Vec<String> {
        attributes
            .iter()
            .filter(|attribute| attribute.path().is_ident("derive"))
            .filter_map(|attribute| {
                attribute
                    .parse_args_with(
                        syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
                    )
                    .ok()
            })
            .flatten()
            .filter_map(|path| {
                path.segments
                    .last()
                    .map(|segment| segment.ident.to_string())
            })
            .collect()
    }

    fn safe_struct(item: &syn::ItemStruct) -> bool {
        if !matches!(item.fields, syn::Fields::Named(_))
            || !matches!(item.vis, syn::Visibility::Inherited)
            || item
                .attrs
                .iter()
                .any(|attribute| attribute.path().is_ident("repr"))
        {
            return false;
        }
        let derives = derive_paths(&item.attrs);
        if derives
            .iter()
            .any(|derive| matches!(derive.as_str(), "Copy" | "Debug"))
            || derives.iter().any(|derive| {
                !matches!(
                    derive.as_str(),
                    "Clone"
                        | "Copy"
                        | "Debug"
                        | "Default"
                        | "PartialEq"
                        | "Eq"
                        | "PartialOrd"
                        | "Ord"
                        | "Hash"
                        | "Serialize"
                        | "Deserialize"
                )
            })
        {
            return false;
        }
        let syn::Fields::Named(fields) = &item.fields else {
            return false;
        };
        !fields.named.iter().any(|field| {
            field
                .ident
                .as_ref()
                .is_some_and(|ident| ident == "__rbp_debug_identity")
        })
    }

    #[derive(Default)]
    struct Declarations(Vec<(String, bool)>);
    impl<'ast> Visit<'ast> for Declarations {
        fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
            self.0.push((item.ident.to_string(), safe_struct(item)));
            syn::visit::visit_item_struct(self, item);
        }
    }

    #[derive(Default)]
    struct CopyImpls(BTreeSet<String>);
    impl<'ast> Visit<'ast> for CopyImpls {
        fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
            if item.trait_.as_ref().is_some_and(|(_, path, _)| {
                path.segments
                    .last()
                    .is_some_and(|segment| segment.ident == "Copy")
            }) && let syn::Type::Path(path) = &*item.self_ty
                && let Some(name) = path.path.segments.last()
            {
                self.0.insert(name.ident.to_string());
            }
            syn::visit::visit_item_impl(self, item);
        }
    }

    struct TracedReceivers<'a> {
        current_path: PathBuf,
        functions: &'a [TraceFunction],
        paths: &'a BTreeMap<&'a Path, PathBuf>,
        owners: BTreeSet<String>,
    }
    impl<'ast> Visit<'ast> for TracedReceivers<'_> {
        fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
            let syn::Type::Path(owner) = &*item.self_ty else {
                syn::visit::visit_item_impl(self, item);
                return;
            };
            let Some(owner) = owner
                .path
                .segments
                .last()
                .map(|segment| segment.ident.to_string())
            else {
                syn::visit::visit_item_impl(self, item);
                return;
            };
            if item.items.iter().any(|impl_item| {
                let syn::ImplItem::Fn(function) = impl_item else {
                    return false;
                };
                if function.sig.receiver().is_none() {
                    return false;
                }
                let range = function.span().byte_range();
                self.functions.iter().any(|trace_function| {
                    self.paths.get(trace_function.source_path.as_path()) == Some(&self.current_path)
                        && function.sig.ident == trace_function.name
                        && trace_function.source_range.start <= range.start
                        && range.end <= trace_function.source_range.end
                })
            }) {
                self.owners.insert(owner);
            }
            syn::visit::visit_item_impl(self, item);
        }
    }

    #[derive(Default)]
    struct UnsafeUses {
        owners: Vec<Option<String>>,
        unsafe_types: BTreeSet<String>,
    }
    impl UnsafeUses {
        fn mark_tokens(&mut self, tokens: proc_macro2::TokenStream) {
            for token in tokens {
                match token {
                    proc_macro2::TokenTree::Ident(ident) => {
                        self.unsafe_types.insert(ident.to_string());
                    }
                    proc_macro2::TokenTree::Group(group) => self.mark_tokens(group.stream()),
                    _ => {}
                }
            }
        }

        fn mark_use_tree(&mut self, tree: &syn::UseTree) {
            match tree {
                syn::UseTree::Path(path) => {
                    self.unsafe_types.insert(path.ident.to_string());
                    self.mark_use_tree(&path.tree);
                }
                syn::UseTree::Name(name) => {
                    self.unsafe_types.insert(name.ident.to_string());
                }
                syn::UseTree::Rename(rename) => {
                    self.unsafe_types.insert(rename.ident.to_string());
                    self.unsafe_types.insert(rename.rename.to_string());
                }
                syn::UseTree::Group(group) => {
                    for item in &group.items {
                        self.mark_use_tree(item);
                    }
                }
                syn::UseTree::Glob(_) => {
                    self.unsafe_types.insert("*".into());
                }
            }
        }

        fn record_path(&mut self, path: &syn::Path) {
            if let Some(last) = path.segments.last() {
                let name = last.ident.to_string();
                if name != "Self" && path.segments.len() != 1 {
                    self.unsafe_types.insert(name);
                }
            }
        }
    }
    impl<'ast> Visit<'ast> for UnsafeUses {
        fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
            let owner = match &*item.self_ty {
                syn::Type::Path(path) => path
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string()),
                _ => None,
            };
            self.owners.push(owner);
            syn::visit::visit_item_impl(self, item);
            self.owners.pop();
        }

        fn visit_expr_struct(&mut self, expression: &'ast syn::ExprStruct) {
            self.record_path(&expression.path);
            syn::visit::visit_expr_struct(self, expression);
        }

        fn visit_pat_struct(&mut self, pattern: &'ast syn::PatStruct) {
            self.record_path(&pattern.path);
            syn::visit::visit_pat_struct(self, pattern);
        }

        fn visit_macro(&mut self, macro_call: &'ast syn::Macro) {
            self.mark_tokens(macro_call.tokens.clone());
            syn::visit::visit_macro(self, macro_call);
        }

        fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
            self.mark_use_tree(&item.tree);
            syn::visit::visit_item_use(self, item);
        }

        fn visit_item_type(&mut self, item: &'ast syn::ItemType) {
            if let syn::Type::Path(path) = &*item.ty
                && let Some(name) = path.path.segments.last()
            {
                self.unsafe_types.insert(name.ident.to_string());
            }
            syn::visit::visit_item_type(self, item);
        }
    }

    let mut declarations = BTreeMap::<String, Vec<Declaration>>::new();
    let mut traced = BTreeSet::new();
    let mut explicit_copy = BTreeSet::new();
    let mut unsafe_uses = BTreeSet::new();
    let mut paths = BTreeMap::new();
    for path in sources
        .keys()
        .chain(trace_map.functions.iter().map(|f| &f.source_path))
    {
        paths
            .entry(path.as_path())
            .or_insert_with(|| path_identity(path));
    }
    for (path, source) in sources {
        let Ok(file) = syn::parse_file(source) else {
            continue;
        };
        let mut local_declarations = Declarations::default();
        local_declarations.visit_file(&file);
        for (name, safe) in local_declarations.0 {
            declarations
                .entry(name)
                .or_default()
                .push(Declaration { safe });
        }
        let mut local_receivers = TracedReceivers {
            current_path: paths[path.as_path()].clone(),
            functions: &trace_map.functions,
            paths: &paths,
            owners: BTreeSet::new(),
        };
        local_receivers.visit_file(&file);
        traced.extend(local_receivers.owners);
        let mut local_copy = CopyImpls::default();
        local_copy.visit_file(&file);
        explicit_copy.extend(local_copy.0);
        let mut local_uses = UnsafeUses::default();
        local_uses.visit_file(&file);
        unsafe_uses.extend(local_uses.unsafe_types);
    }

    declarations
        .into_iter()
        .filter_map(|(name, declarations)| {
            let [declaration] = declarations.as_slice() else {
                return None;
            };
            (declaration.safe
                && traced.contains(&name)
                && !explicit_copy.contains(&name)
                && !unsafe_uses.contains("*")
                && !unsafe_uses.contains(&name))
            .then_some(name)
        })
        .collect()
}

/// One event emitted by a traced process. `sequence` is strictly increasing
/// within a build; call and task IDs let the viewer group nested and concurrent work.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TraceEvent {
    pub build_id: BuildId,
    pub sequence: u64,
    pub function_id: String,
    pub node_id: Option<NodeId>,
    pub call_id: u64,
    pub task_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug_object_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug_object_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug_object_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug_object_snapshot: Option<serde_json::Value>,
    pub kind: TraceEventKind,
}

/// Bounded, typed value captured at the moment a watched binding is evaluated.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TraceWatchSnapshot {
    pub type_name: String,
    pub display: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<TraceWatchField>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TraceWatchField {
    pub name: String,
    pub value: TraceWatchSnapshot,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TraceEventKind {
    DebugObjectCreated,
    DebugObjectDestroyed,
    DebugObjectSnapshot,
    FunctionEnter,
    FunctionExit,
    NodeEnter,
    NodeExit {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_micros: Option<u64>,
    },
    AwaitResume,
    Branch {
        arm: String,
    },
    Watch {
        name: String,
        value: String,
        redacted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snapshot: Option<TraceWatchSnapshot>,
    },
    Error {
        message: String,
    },
    Gap {
        first_sequence: u64,
        last_sequence: u64,
        dropped: u64,
    },
}

/// Instrument generated source in memory for a trace run. Source files opened by
/// the editor are never modified by this pass.
pub fn instrument_code(
    code: &str,
    trace_map: &TraceMap,
    path_identity: impl Fn(&Path) -> PathBuf,
) -> Result<String> {
    let sources = BTreeMap::from([(
        trace_map
            .functions
            .first()
            .map(|function| function.source_path.clone())
            .unwrap_or_default(),
        code.to_owned(),
    )]);
    let stable_types = stable_debug_object_types(&sources, trace_map, path_identity);
    instrument_code_inner(code, trace_map, true, None, &stable_types, None)
}

pub fn instrument_code_with_paths(
    code: &str,
    trace_map: &TraceMap,
    inject_runtime: bool,
    path_edits: &[(Range<usize>, String)],
    path_identity: impl Fn(&Path) -> PathBuf,
) -> Result<String> {
    instrument_code_with_paths_and_runtime(
        code,
        trace_map,
        inject_runtime,
        path_edits,
        None,
        path_identity,
    )
}

pub fn instrument_code_with_paths_and_runtime(
    code: &str,
    trace_map: &TraceMap,
    inject_runtime: bool,
    path_edits: &[(Range<usize>, String)],
    runtime_file: Option<&Path>,
    path_identity: impl Fn(&Path) -> PathBuf,
) -> Result<String> {
    let sources = BTreeMap::from([(
        trace_map
            .functions
            .first()
            .map(|function| function.source_path.clone())
            .unwrap_or_default(),
        code.to_owned(),
    )]);
    let stable_types = stable_debug_object_types(&sources, trace_map, path_identity);
    instrument_code_with_paths_and_runtime_and_objects(
        code,
        trace_map,
        inject_runtime,
        path_edits,
        runtime_file,
        &stable_types,
    )
}

pub fn instrument_code_with_paths_and_runtime_and_objects(
    code: &str,
    trace_map: &TraceMap,
    inject_runtime: bool,
    path_edits: &[(Range<usize>, String)],
    runtime_file: Option<&Path>,
    stable_types: &BTreeSet<String>,
) -> Result<String> {
    instrument_code_with_paths_and_runtime_and_objects_and_trace_types(
        code,
        trace_map,
        inject_runtime,
        path_edits,
        runtime_file,
        stable_types,
        None,
    )
}

pub fn instrument_code_with_paths_and_runtime_and_objects_and_trace_types(
    code: &str,
    trace_map: &TraceMap,
    inject_runtime: bool,
    path_edits: &[(Range<usize>, String)],
    runtime_file: Option<&Path>,
    stable_types: &BTreeSet<String>,
    workspace_trace_types: Option<&BTreeSet<String>>,
) -> Result<String> {
    if path_edits.is_empty() {
        return instrument_code_inner(
            code,
            trace_map,
            inject_runtime,
            runtime_file,
            stable_types,
            workspace_trace_types,
        );
    }
    let mut prepared = code.to_owned();
    for (range, replacement) in path_edits.iter().rev() {
        anyhow::ensure!(
            range.start <= range.end && range.end <= prepared.len(),
            "Invalid temporary module path edit"
        );
        prepared.replace_range(range.clone(), replacement);
    }
    let mut adjusted = trace_map.clone();
    for function in &mut adjusted.functions {
        shift_range(&mut function.source_range, path_edits);
        for node in &mut function.nodes {
            shift_range(&mut node.source_range, path_edits);
        }
    }
    instrument_code_inner(
        &prepared,
        &adjusted,
        inject_runtime,
        runtime_file,
        stable_types,
        workspace_trace_types,
    )
}

#[derive(Clone, Copy)]
enum WatchCapture {
    Unsupported,
    Redacted,
    DisplayScalar,
    DisplayString,
    DebugValue,
    TypedSnapshot,
    TypedFieldSnapshot,
    ReceiverPath,
    OpaqueSnapshot,
}

#[derive(Clone)]
struct WatchBinding {
    name: String,
    identifier: String,
    scope: Range<usize>,
    visible_at: usize,
    source_range: Range<usize>,
    capture: WatchCapture,
    field_path: Option<Vec<SnapshotStep>>,
    index_local: bool,
}

fn simple_watch_type(
    ty: &syn::Type,
    debug_types: &BTreeSet<String>,
    trace_types: &BTreeSet<String>,
) -> WatchCapture {
    fn path_type(path: &syn::TypePath) -> WatchCapture {
        if path.qself.is_some() {
            return WatchCapture::Unsupported;
        }
        let segments = path
            .path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string());
        let names = segments.collect::<Vec<_>>();
        if (names.len() == 1 && names[0] == "String")
            || (names.len() == 3
                && names[0] == "std"
                && names[1] == "string"
                && names[2] == "String")
        {
            return WatchCapture::DisplayString;
        }
        if path.path.leading_colon.is_none()
            && names.len() == 1
            && matches!(
                names[0].as_str(),
                "bool"
                    | "char"
                    | "i8"
                    | "i16"
                    | "i32"
                    | "i64"
                    | "i128"
                    | "isize"
                    | "u8"
                    | "u16"
                    | "u32"
                    | "u64"
                    | "u128"
                    | "usize"
                    | "f32"
                    | "f64"
            )
        {
            return WatchCapture::DisplayScalar;
        }
        if path.path.leading_colon.is_none() && names.len() == 1 && names[0] == "str" {
            return WatchCapture::DisplayScalar;
        }
        WatchCapture::Unsupported
    }

    let display = match ty {
        syn::Type::Path(path) => path_type(path),
        syn::Type::Reference(reference) if reference.mutability.is_none() => {
            simple_watch_type(&reference.elem, debug_types, trace_types)
        }
        syn::Type::Paren(paren) => simple_watch_type(&paren.elem, debug_types, trace_types),
        syn::Type::Group(group) => simple_watch_type(&group.elem, debug_types, trace_types),
        _ => WatchCapture::Unsupported,
    };
    if supports_trace_snapshot_type(ty, trace_types) {
        return WatchCapture::TypedSnapshot;
    }
    if !matches!(display, WatchCapture::Unsupported) {
        return display;
    }
    if supports_debug_type(ty, debug_types) {
        WatchCapture::DebugValue
    } else {
        WatchCapture::Unsupported
    }
}

fn supports_trace_snapshot_type(ty: &syn::Type, local_types: &BTreeSet<String>) -> bool {
    use syn::GenericArgument;

    match ty {
        syn::Type::Reference(reference) if reference.mutability.is_none() => {
            supports_trace_snapshot_type(&reference.elem, local_types)
        }
        syn::Type::Paren(paren) => supports_trace_snapshot_type(&paren.elem, local_types),
        syn::Type::Group(group) => supports_trace_snapshot_type(&group.elem, local_types),
        syn::Type::Array(array) => supports_trace_snapshot_type(&array.elem, local_types),
        syn::Type::Slice(slice) => supports_trace_snapshot_type(&slice.elem, local_types),
        syn::Type::Tuple(tuple) => {
            tuple.elems.len() <= 12
                && tuple
                    .elems
                    .iter()
                    .all(|ty| supports_trace_snapshot_type(ty, local_types))
        }
        syn::Type::Path(path) if path.qself.is_none() => {
            let names = path
                .path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect::<Vec<_>>();
            let name_refs = names.iter().map(String::as_str).collect::<Vec<_>>();
            if names.len() == 1
                && matches!(
                    names[0].as_str(),
                    "bool"
                        | "char"
                        | "i8"
                        | "i16"
                        | "i32"
                        | "i64"
                        | "i128"
                        | "isize"
                        | "u8"
                        | "u16"
                        | "u32"
                        | "u64"
                        | "u128"
                        | "usize"
                        | "f32"
                        | "f64"
                        | "str"
                        | "String"
                        | "PathBuf"
                        | "Path"
                        | "OsString"
                        | "OsStr"
                        | "Duration"
                        | "SystemTime"
                        | "IpAddr"
                        | "Ipv4Addr"
                        | "Ipv6Addr"
                        | "SocketAddr"
                        | "SocketAddrV4"
                        | "SocketAddrV6"
                        | "NonZeroI8"
                        | "NonZeroI16"
                        | "NonZeroI32"
                        | "NonZeroI64"
                        | "NonZeroI128"
                        | "NonZeroIsize"
                        | "NonZeroU8"
                        | "NonZeroU16"
                        | "NonZeroU32"
                        | "NonZeroU64"
                        | "NonZeroU128"
                        | "NonZeroUsize"
                )
                || matches!(
                    name_refs.as_slice(),
                    ["std", "string", "String"]
                        | ["std", "path", "PathBuf"]
                        | ["std", "path", "Path"]
                        | ["std", "ffi", "OsString"]
                        | ["std", "ffi", "OsStr"]
                        | ["std", "time", "Duration"]
                        | ["std", "time", "SystemTime"]
                        | ["std", "net", "IpAddr"]
                        | ["std", "net", "Ipv4Addr"]
                        | ["std", "net", "Ipv6Addr"]
                        | ["std", "net", "SocketAddr"]
                        | ["std", "net", "SocketAddrV4"]
                        | ["std", "net", "SocketAddrV6"]
                        | ["std", "num", "NonZeroI8"]
                        | ["std", "num", "NonZeroI16"]
                        | ["std", "num", "NonZeroI32"]
                        | ["std", "num", "NonZeroI64"]
                        | ["std", "num", "NonZeroI128"]
                        | ["std", "num", "NonZeroIsize"]
                        | ["std", "num", "NonZeroU8"]
                        | ["std", "num", "NonZeroU16"]
                        | ["std", "num", "NonZeroU32"]
                        | ["std", "num", "NonZeroU64"]
                        | ["std", "num", "NonZeroU128"]
                        | ["std", "num", "NonZeroUsize"]
                )
            {
                return true;
            }
            // Only fully qualified types with a validated external schema are added
            // under their qualified name. Never match an unrelated local short name.
            if names.len() == 2 && local_types.contains(&names.join("::"))
                && path.path.segments.iter().all(|s| matches!(s.arguments, syn::PathArguments::None))
            {
                return true;
            }
            let local_path = names.len() == 1
                || (names.len() > 1
                    && matches!(
                        names.first().map(String::as_str),
                        Some("crate" | "self" | "super")
                    ));
            if local_path && names.last().is_some_and(|name| local_types.contains(name)) {
                let Some(last) = path.path.segments.last() else {
                    return false;
                };
                return match &last.arguments {
                    syn::PathArguments::None => true,
                    syn::PathArguments::AngleBracketed(arguments) => arguments
                        .args
                        .iter()
                        .filter_map(|argument| match argument {
                            GenericArgument::Type(ty) => Some(ty),
                            _ => None,
                        })
                        .all(|ty| supports_trace_snapshot_type(ty, local_types)),
                    syn::PathArguments::Parenthesized(_) => false,
                };
            }
            let Some(last) = path.path.segments.last() else {
                return false;
            };
            let syn::PathArguments::AngleBracketed(arguments) = &last.arguments else {
                return false;
            };
            let type_arguments = arguments
                .args
                .iter()
                .filter_map(|argument| match argument {
                    GenericArgument::Type(ty) => Some(ty),
                    _ => None,
                })
                .collect::<Vec<_>>();

            match name_refs.as_slice() {
                [name]
                    if matches!(
                        *name,
                        "Option"
                            | "Vec"
                            | "Box"
                            | "Arc"
                            | "Rc"
                            | "VecDeque"
                            | "LinkedList"
                            | "BinaryHeap"
                    ) =>
                {
                    type_arguments.len() == 1
                        && supports_trace_snapshot_type(type_arguments[0], local_types)
                }
                [name] if *name == "Result" => {
                    type_arguments.len() == 2
                        && type_arguments
                            .iter()
                            .all(|ty| supports_trace_snapshot_type(ty, local_types))
                }
                ["std", "option", "Option"]
                | ["std", "vec", "Vec"]
                | ["std", "boxed", "Box"]
                | ["std", "sync", "Arc"]
                | ["std", "rc", "Rc"]
                | ["std", "collections", "VecDeque"]
                | ["std", "collections", "LinkedList"]
                | ["std", "collections", "BinaryHeap"] => {
                    type_arguments.len() == 1
                        && supports_trace_snapshot_type(type_arguments[0], local_types)
                }
                [name] if *name == "Cow" => {
                    type_arguments.len() == 1
                        && supports_trace_snapshot_type(type_arguments[0], local_types)
                }
                ["std", "borrow", "Cow"] => {
                    type_arguments.len() == 1
                        && supports_trace_snapshot_type(type_arguments[0], local_types)
                }
                [name] if *name == "Range" || *name == "RangeInclusive" => {
                    type_arguments.len() == 1
                        && supports_trace_snapshot_type(type_arguments[0], local_types)
                }
                ["std", "ops", "Range"] | ["std", "ops", "RangeInclusive"] => {
                    type_arguments.len() == 1
                        && supports_trace_snapshot_type(type_arguments[0], local_types)
                }
                ["std", "result", "Result"] => {
                    type_arguments.len() == 2
                        && type_arguments
                            .iter()
                            .all(|ty| supports_trace_snapshot_type(ty, local_types))
                }
                [name] if *name == "HashMap" || *name == "BTreeMap" => {
                    type_arguments.len() >= 2
                        && type_arguments[..2]
                            .iter()
                            .all(|ty| supports_trace_snapshot_type(ty, local_types))
                }
                ["std", "collections", name] if *name == "HashMap" || *name == "BTreeMap" => {
                    type_arguments.len() >= 2
                        && type_arguments[..2]
                            .iter()
                            .all(|ty| supports_trace_snapshot_type(ty, local_types))
                }
                [name] if *name == "HashSet" || *name == "BTreeSet" => {
                    type_arguments.len() == 1
                        && supports_trace_snapshot_type(type_arguments[0], local_types)
                }
                ["std", "collections", name] if *name == "HashSet" || *name == "BTreeSet" => {
                    type_arguments.len() == 1
                        && supports_trace_snapshot_type(type_arguments[0], local_types)
                }
                _ => false,
            }
        }
        _ => false,
    }
}

fn supports_debug_type(ty: &syn::Type, debug_types: &BTreeSet<String>) -> bool {
    use syn::GenericArgument;

    fn path_names(path: &syn::TypePath) -> Vec<String> {
        path.path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect()
    }

    fn accepted_path(names: &[String], short: &str, qualified: &[&str]) -> bool {
        names.len() == 1 && names[0] == short
            || names
                .iter()
                .map(String::as_str)
                .eq(qualified.iter().copied())
    }

    fn type_arguments(path: &syn::TypePath) -> Option<Vec<&syn::Type>> {
        let syn::PathArguments::AngleBracketed(arguments) = &path.path.segments.last()?.arguments
        else {
            return None;
        };
        arguments
            .args
            .iter()
            .map(|argument| match argument {
                GenericArgument::Type(ty) => Some(ty),
                _ => None,
            })
            .collect()
    }

    match ty {
        syn::Type::Reference(reference) if reference.mutability.is_none() => {
            supports_debug_type(&reference.elem, debug_types)
        }
        syn::Type::Paren(paren) => supports_debug_type(&paren.elem, debug_types),
        syn::Type::Group(group) => supports_debug_type(&group.elem, debug_types),
        syn::Type::Array(array) => supports_debug_type(&array.elem, debug_types),
        syn::Type::Tuple(tuple) => tuple
            .elems
            .iter()
            .all(|ty| supports_debug_type(ty, debug_types)),
        syn::Type::Path(path) if path.qself.is_none() => {
            let names = path_names(path);
            let builtin = names.len() == 1
                && matches!(
                    names[0].as_str(),
                    "bool"
                        | "char"
                        | "i8"
                        | "i16"
                        | "i32"
                        | "i64"
                        | "i128"
                        | "isize"
                        | "u8"
                        | "u16"
                        | "u32"
                        | "u64"
                        | "u128"
                        | "usize"
                        | "f32"
                        | "f64"
                        | "str"
                        | "String"
                )
                || names == ["std", "string", "String"];
            if builtin {
                return true;
            }

            let standard_container = [
                ("Option", &["std", "option", "Option"][..], 1),
                ("Result", &["std", "result", "Result"][..], 2),
                ("Vec", &["std", "vec", "Vec"][..], 1),
                ("Box", &["std", "boxed", "Box"][..], 1),
                ("HashMap", &["std", "collections", "HashMap"][..], 2),
                ("BTreeMap", &["std", "collections", "BTreeMap"][..], 2),
                ("HashSet", &["std", "collections", "HashSet"][..], 1),
                ("BTreeSet", &["std", "collections", "BTreeSet"][..], 1),
            ];
            let standard_container =
                standard_container
                    .iter()
                    .any(|(short, qualified, value_arguments)| {
                        if !accepted_path(&names, short, qualified) {
                            return false;
                        }
                        type_arguments(path).is_some_and(|arguments| {
                            arguments.get(..*value_arguments).is_some_and(|values| {
                                values.iter().all(|ty| supports_debug_type(ty, debug_types))
                            })
                        })
                    });
            let derived_local_type = names.last().is_some_and(|name| debug_types.contains(name))
                && match &path.path.segments.last().map(|segment| &segment.arguments) {
                    Some(syn::PathArguments::None) => true,
                    Some(syn::PathArguments::AngleBracketed(arguments)) => {
                        arguments.args.iter().all(|argument| match argument {
                            GenericArgument::Type(ty) => supports_debug_type(ty, debug_types),
                            GenericArgument::Lifetime(_) | GenericArgument::Const(_) => true,
                            _ => false,
                        })
                    }
                    _ => false,
                };
            standard_container || derived_local_type
        }
        _ => false,
    }
}

fn secret_watch_name(name: &str) -> bool {
    let compact = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .flat_map(char::to_lowercase)
        .collect::<String>();
    [
        "password",
        "passwd",
        "secret",
        "token",
        "credential",
        "authorization",
        "auth",
        "apikey",
        "privatekey",
        "accesskey",
        "sessionkey",
        "signingkey",
        "encryptionkey",
    ]
    .iter()
    .any(|marker| compact.contains(marker))
}

fn inferred_watch_capture(expression: &syn::Expr) -> Option<WatchCapture> {
    use syn::parse::Parser;

    match expression {
        syn::Expr::Lit(literal) => match &literal.lit {
            syn::Lit::Bool(_)
            | syn::Lit::Byte(_)
            | syn::Lit::Char(_)
            | syn::Lit::Float(_)
            | syn::Lit::Int(_) => Some(WatchCapture::DisplayScalar),
            syn::Lit::Str(_) => Some(WatchCapture::DisplayString),
            _ => None,
        },
        syn::Expr::Paren(paren) => inferred_watch_capture(&paren.expr),
        syn::Expr::Group(group) => inferred_watch_capture(&group.expr),
        syn::Expr::Reference(reference) if reference.mutability.is_none() => {
            inferred_watch_capture(&reference.expr)
        }
        syn::Expr::Array(array) => array
            .elems
            .iter()
            .all(|element| inferred_watch_capture(element).is_some())
            .then_some(WatchCapture::DebugValue),
        syn::Expr::Tuple(tuple) => tuple
            .elems
            .iter()
            .all(|element| inferred_watch_capture(element).is_some())
            .then_some(WatchCapture::DebugValue),
        syn::Expr::Unary(unary) => inferred_watch_capture(&unary.expr),
        syn::Expr::Cast(cast) => {
            let capture = simple_watch_type(&cast.ty, &BTreeSet::new(), &BTreeSet::new());
            (!matches!(capture, WatchCapture::Unsupported)).then_some(capture)
        }
        syn::Expr::Call(call) => {
            let syn::Expr::Path(path) = call.func.as_ref() else {
                return None;
            };
            let constructor = path.path.segments.last()?.ident.to_string();
            if !matches!(constructor.as_str(), "Some" | "Ok" | "Err") || call.args.len() != 1 {
                return None;
            }
            inferred_watch_capture(call.args.first()?).map(|_| WatchCapture::DebugValue)
        }
        syn::Expr::Macro(mac) if mac.mac.path.is_ident("vec") => {
            let expressions =
                syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated
                    .parse2(mac.mac.tokens.clone())
                    .ok()?;
            (!expressions.is_empty()
                && expressions
                    .iter()
                    .all(|element| inferred_watch_capture(element).is_some()))
            .then_some(WatchCapture::DebugValue)
        }
        _ => None,
    }
}

pub fn pattern_identifiers(pattern: &syn::Pat) -> Vec<syn::Ident> {
    struct Identifiers(Vec<syn::Ident>);
    impl<'ast> syn::visit::Visit<'ast> for Identifiers {
        fn visit_pat_ident(&mut self, pattern: &'ast syn::PatIdent) {
            self.0.push(pattern.ident.clone());
            syn::visit::visit_pat_ident(self, pattern);
        }
    }
    let mut identifiers = Identifiers(Vec::new());
    syn::visit::Visit::visit_pat(&mut identifiers, pattern);
    identifiers.0
}

fn display_ident(ident: &syn::Ident) -> String {
    let name = ident.to_string();
    name.strip_prefix("r#").unwrap_or(&name).to_owned()
}

fn source_ident(ident: &syn::Ident, source: &str) -> String {
    let range = ident.span().byte_range();
    source
        .get(range)
        .map(str::to_owned)
        .unwrap_or_else(|| ident.to_string())
}

#[expect(clippy::too_many_arguments, reason = "Mirrors the trace binding context and scope")]
fn watch_bindings(
    pattern: &syn::Pat,
    ty: Option<&syn::Type>,
    inferred_capture: Option<WatchCapture>,
    initialized: bool,
    scope: Range<usize>,
    visible_at: usize,
    source_range: Range<usize>,
    source: &str,
    debug_types: &BTreeSet<String>,
    trace_types: &BTreeSet<String>,
) -> Vec<WatchBinding> {
    let identifiers = pattern_identifiers(pattern);
    let simple_ident = match pattern {
        syn::Pat::Ident(ident) if ident.by_ref.is_none() && ident.subpat.is_none() => {
            Some(ident.ident.to_string())
        }
        _ => None,
    };
    let capture = ty
        .map(|ty| simple_watch_type(ty, debug_types, trace_types))
        .or(inferred_capture)
        .unwrap_or(WatchCapture::Unsupported);
    identifiers
        .into_iter()
        .map(|ident| {
            let name = display_ident(&ident);
            let token = ident.to_string();
            let capture = if secret_watch_name(&name) {
                if initialized {
                    WatchCapture::Redacted
                } else {
                    WatchCapture::Unsupported
                }
            } else if initialized && simple_ident.as_deref() == Some(token.as_str()) {
                capture
            } else {
                WatchCapture::Unsupported
            };
            WatchBinding {
                name,
                identifier: source_ident(&ident, source),
                scope: scope.clone(),
                visible_at,
                source_range: source_range.clone(),
                capture,
                field_path: None,
                index_local: matches!(capture, WatchCapture::TypedSnapshot)
                    && matches!(ty, Some(syn::Type::Path(p)) if p.path.is_ident("usize"))
                    && matches!(pattern, syn::Pat::Ident(p) if p.mutability.is_none()),
            }
        })
        .collect()
}

fn trace_node_for_range(function: &TraceFunction, range: &Range<usize>) -> Option<u64> {
    function
        .nodes
        .iter()
        .filter(|node| node.source_range.start <= range.start && range.end <= node.source_range.end)
        .min_by_key(|node| node.source_range.len())
        .map(|node| node.id.0 as u64)
}

fn contains_let_expression(expression: &syn::Expr) -> bool {
    struct Finder(bool);
    impl<'ast> syn::visit::Visit<'ast> for Finder {
        fn visit_expr_let(&mut self, _: &'ast syn::ExprLet) {
            self.0 = true;
        }
    }

    let mut finder = Finder(false);
    syn::visit::Visit::visit_expr(&mut finder, expression);
    finder.0
}

fn watch_call(
    runtime: &str,
    function_id: &str,
    node_id: Option<u64>,
    call_id: &str,
    binding: &WatchBinding,
) -> String {
    let node = node_id.map_or_else(|| "None".to_owned(), |id| format!("Some({id})"));
    let name = format!("{:?}", binding.name);
    match binding.capture {
        WatchCapture::Unsupported => String::new(),
        WatchCapture::Redacted => format!(
            " #[allow(unreachable_code)] {{ {runtime}::watch_redacted({function_id}, {node}, {call_id}, {name}); }}"
        ),
        WatchCapture::DisplayScalar => format!(
            " #[allow(unreachable_code)] {{ {runtime}::watch_value({function_id}, {node}, {call_id}, {name}, {}); }}",
            binding.identifier
        ),
        WatchCapture::DisplayString => format!(
            " #[allow(unreachable_code)] {{ {runtime}::watch_value({function_id}, {node}, {call_id}, {name}, &{}); }}",
            binding.identifier
        ),
        WatchCapture::DebugValue => format!(
            " #[allow(unreachable_code)] {{ {runtime}::watch_debug({function_id}, {node}, {call_id}, {name}, &{}); }}",
            binding.identifier
        ),
        WatchCapture::TypedSnapshot => format!(
            " #[allow(unreachable_code)] {{ {runtime}::watch_typed({function_id}, {node}, {call_id}, {name}, &{}); }}",
            binding.identifier
        ),
        WatchCapture::TypedFieldSnapshot | WatchCapture::ReceiverPath => {
            let path = binding
                .field_path
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(SnapshotStep::emit)
                .collect::<Vec<_>>()
                .join(", ");
            let selected = snapshot_selection(runtime, &binding.identifier, &path);
            format!(
                " #[allow(unreachable_code)] {{ {runtime}::watch_selected_path({function_id}, {node}, {call_id}, {name}, {selected}); }}"
            )
        }
        WatchCapture::OpaqueSnapshot => format!(
            " #[allow(unreachable_code)] {{ {runtime}::watch_opaque({function_id}, {node}, {call_id}, {name}, &{}); }}",
            binding.identifier
        ),
    }
}

fn snapshot_selection(runtime: &str, root: &str, path: &str) -> String {
    if root == "self" {
        format!(
            "{{ use {runtime}::SelectReceiver as _; (&&&{runtime}::ReceiverSnapshot(self)).selected_field(&[{path}]) }}"
        )
    } else {
        format!("{runtime}::TraceSnapshot::trace_selected(&{root}, &[{path}])")
    }
}

fn graph_watch_capture(
    runtime: &str,
    watch: &TraceWatch,
    bindings: &[WatchBinding],
    statement: &Range<usize>,
    debug_types: &BTreeSet<String>,
    trace_types: &BTreeSet<String>,
) -> Option<WatchBinding> {
    if watch.trace_only {
        return None;
    }
    let expression = syn::parse_str::<syn::Expr>(&watch.expression).ok()?;
    let generated_multi_output = match &expression {
        syn::Expr::Field(field) => {
            matches!(field.base.as_ref(), syn::Expr::Path(base)
            if base.qself.is_none() && base.path.is_ident(&format!("v{}", watch.node_id.0)))
                && matches!(&field.member, syn::Member::Unnamed(_))
        }
        _ => false,
    };
    let capture = match &expression {
        syn::Expr::Lit(literal) => match &literal.lit {
            syn::Lit::Str(_) => WatchCapture::DisplayString,
            syn::Lit::Int(_) | syn::Lit::Float(_) | syn::Lit::Bool(_) | syn::Lit::Char(_) => {
                WatchCapture::DisplayScalar
            }
            _ => WatchCapture::Unsupported,
        },
        syn::Expr::Unary(unary) if matches!(unary.op, syn::UnOp::Neg(_)) => {
            if matches!(&*unary.expr, syn::Expr::Lit(literal) if matches!(literal.lit, syn::Lit::Int(_) | syn::Lit::Float(_)))
            {
                WatchCapture::DisplayScalar
            } else {
                WatchCapture::Unsupported
            }
        }
        syn::Expr::Path(path) if path.qself.is_none() && path.path.segments.len() == 1 => {
            let identifier = path.path.segments.first()?.ident.to_string();
            let binding = bindings
                .iter()
                .filter(|binding| {
                    binding.identifier == identifier
                        && binding.visible_at <= statement.end
                        && binding.scope.start <= statement.start
                        && statement.end <= binding.scope.end
                })
                .max_by_key(|binding| binding.visible_at)?;
            if matches!(binding.capture, WatchCapture::Unsupported) {
                watch
                    .type_name
                    .as_deref()
                    .and_then(|type_name| syn::parse_str::<syn::Type>(type_name).ok())
                    .map(|ty| simple_watch_type(&ty, debug_types, trace_types))
                    .filter(|capture| {
                        !matches!(capture, WatchCapture::Unsupported | WatchCapture::Redacted)
                    })
                    .unwrap_or(WatchCapture::Unsupported)
            } else {
                binding.capture
            }
        }
        syn::Expr::Field(_) if generated_multi_output => WatchCapture::DebugValue,
        _ => WatchCapture::Unsupported,
    };
    if !matches!(capture, WatchCapture::Unsupported) {
        return Some(WatchBinding {
            name: watch.name.clone(),
            identifier: watch.expression.clone(),
            scope: statement.clone(),
            visible_at: statement.end,
            source_range: statement.clone(),
            capture,
            field_path: None,
            index_local: false,
        });
    }

    if let Some((identifier, field_path)) =
        safe_graph_watch_field_path(runtime, &expression, bindings, statement)
    {
        return Some(WatchBinding {
            name: watch.name.clone(),
            identifier,
            scope: statement.clone(),
            visible_at: statement.end,
            source_range: statement.clone(),
            capture: WatchCapture::TypedFieldSnapshot,
            field_path: Some(field_path),
            index_local: false,
        });
    }

    let identifier = safe_graph_watch_expression(&expression, bindings, statement)?;
    Some(WatchBinding {
        name: watch.name.clone(),
        identifier,
        scope: statement.clone(),
        visible_at: statement.end,
        source_range: statement.clone(),
        capture: WatchCapture::TypedSnapshot,
        field_path: None,
        index_local: false,
    })
}

#[derive(Clone)]
enum SnapshotStep {
    Field(String),
    Offset(String),
}

impl SnapshotStep {
    fn emit(&self) -> String {
        match self {
            Self::Field(name) => format!("{name:?}"),
            // An invalid offset cannot match a sequence member. The runtime
            // reports it as unavailable instead of indexing the program again.
            Self::Offset(expr) => {
                format!(r#"&({expr}).map(|i| ::std::format!("[{{}}]", i)).unwrap_or_default()"#)
            }
        }
    }
}

// Build an Option<usize> using only immutable primitive bindings and checked
// operations. Never splice the user's index expression into the trace hook.
fn snapshot_offset(
    runtime: &str,
    expr: &syn::Expr,
    bindings: &[WatchBinding],
    statement: &Range<usize>,
    budget: &mut usize,
) -> Option<String> {
    *budget = budget.checked_sub(1)?;
    match expr {
        syn::Expr::Lit(lit) => {
            let syn::Lit::Int(n) = &lit.lit else {
                return None;
            };
            if !matches!(n.suffix(), "" | "usize") {
                return None;
            }
            Some(format!(
                "::core::option::Option::Some({}usize)",
                n.base10_parse::<usize>().ok()?
            ))
        }
        syn::Expr::Field(_) => {
            // Only literal field chains are eligible here. Do not recursively
            // follow an index expression supplied as part of its own offset.
            let mut base = expr;
            loop {
                *budget = budget.checked_sub(1)?;
                base = match base {
                    syn::Expr::Field(f) => &f.base,
                    syn::Expr::Reference(r) if r.mutability.is_none() => &r.expr,
                    syn::Expr::Paren(p) => &p.expr,
                    syn::Expr::Group(g) => &g.expr,
                    syn::Expr::Path(_) => break,
                    _ => return None,
                };
            }
            let (root, fields) = safe_graph_watch_field_path(runtime, expr, bindings, statement)?;
            let path = fields
                .iter()
                .map(SnapshotStep::emit)
                .collect::<Vec<_>>()
                .join(", ");
            let selected = snapshot_selection(runtime, &root, &path);
            Some(format!("{runtime}::snapshot_index({selected})"))
        }
        syn::Expr::Path(p) if p.qself.is_none() => {
            let name = p.path.get_ident()?.to_string();
            let binding = bindings
                .iter()
                .filter(|b| {
                    b.identifier == name
                        && b.visible_at <= statement.end
                        && b.scope.start <= statement.start
                        && statement.end <= b.scope.end
                })
                .max_by_key(|b| b.visible_at)?;
            binding
                .index_local
                .then(|| format!("::core::option::Option::Some({})", binding.identifier))
        }
        syn::Expr::Paren(p) => snapshot_offset(runtime, &p.expr, bindings, statement, budget),
        syn::Expr::Group(g) => snapshot_offset(runtime, &g.expr, bindings, statement, budget),
        syn::Expr::Binary(b) => {
            let op = match b.op {
                syn::BinOp::Add(_) => "checked_add",
                syn::BinOp::Sub(_) => "checked_sub",
                syn::BinOp::Mul(_) => "checked_mul",
                _ => return None,
            };
            let left = snapshot_offset(runtime, &b.left, bindings, statement, budget)?;
            let right = snapshot_offset(runtime, &b.right, bindings, statement, budget)?;
            Some(format!(
                "({left}).zip({right}).and_then(|(a,b)| ::core::primitive::usize::{op}(a,b))"
            ))
        }
        _ => None,
    }
}

fn safe_graph_watch_field_path(
    runtime: &str,
    expression: &syn::Expr,
    bindings: &[WatchBinding],
    statement: &Range<usize>,
) -> Option<(String, Vec<SnapshotStep>)> {
    fn path(
        runtime: &str,
        expression: &syn::Expr,
        bindings: &[WatchBinding],
        statement: &Range<usize>,
    ) -> Option<(String, Vec<SnapshotStep>)> {
        match expression {
            syn::Expr::Path(path) if path.qself.is_none() && path.path.segments.len() == 1 => {
                let identifier = path.path.segments.first()?.ident.to_string();
                let binding = bindings
                    .iter()
                    .filter(|binding| {
                        binding.identifier == identifier
                            && binding.visible_at <= statement.end
                            && binding.scope.start <= statement.start
                            && statement.end <= binding.scope.end
                    })
                    .max_by_key(|binding| binding.visible_at)?;
                if !matches!(
                    binding.capture,
                    WatchCapture::TypedSnapshot | WatchCapture::ReceiverPath
                ) {
                    return None;
                }
                Some((binding.identifier.clone(), Vec::new()))
            }
            syn::Expr::Field(field) => {
                let (identifier, mut fields) = path(runtime, &field.base, bindings, statement)?;
                let member = match &field.member {
                    syn::Member::Named(ident) => {
                        let name = ident.to_string();
                        name.strip_prefix("r#").unwrap_or(&name).to_owned()
                    }
                    syn::Member::Unnamed(index) => index.index.to_string(),
                };
                fields.push(SnapshotStep::Field(member));
                Some((identifier, fields))
            }
            syn::Expr::Index(index) => {
                let (identifier, mut fields) = path(runtime, &index.expr, bindings, statement)?;
                let step = if let syn::Expr::Lit(literal) = index.index.as_ref()
                    && let syn::Lit::Int(number) = &literal.lit
                {
                    SnapshotStep::Field(format!("[{}]", number.base10_parse::<usize>().ok()?))
                } else {
                    SnapshotStep::Offset(snapshot_offset(
                        runtime,
                        &index.index,
                        bindings,
                        statement,
                        &mut 32,
                    )?)
                };
                fields.push(step);
                Some((identifier, fields))
            }
            syn::Expr::Reference(reference) if reference.mutability.is_none() => {
                path(runtime, &reference.expr, bindings, statement)
            }
            syn::Expr::Paren(paren) => path(runtime, &paren.expr, bindings, statement),
            syn::Expr::Group(group) => path(runtime, &group.expr, bindings, statement),
            _ => None,
        }
    }

    let (identifier, path) = path(runtime, expression, bindings, statement)?;
    (!path.is_empty()).then_some((identifier, path))
}

/// Builds a pure tuple/array expression from literals and in-scope locals.
/// Locals are borrowed before aggregation so a historical pin watch cannot
/// move a value out of the user's program.
fn safe_graph_watch_expression(
    expression: &syn::Expr,
    bindings: &[WatchBinding],
    statement: &Range<usize>,
) -> Option<String> {
    use quote::ToTokens;

    fn safe_value(
        expression: &syn::Expr,
        bindings: &[WatchBinding],
        statement: &Range<usize>,
    ) -> Option<String> {
        match expression {
            syn::Expr::Lit(literal)
                if matches!(
                    literal.lit,
                    syn::Lit::Str(_)
                        | syn::Lit::Int(_)
                        | syn::Lit::Float(_)
                        | syn::Lit::Bool(_)
                        | syn::Lit::Char(_)
                ) =>
            {
                Some(literal.to_token_stream().to_string())
            }
            syn::Expr::Path(path) if path.qself.is_none() && path.path.segments.len() == 1 => {
                let identifier = path.path.segments.first()?.ident.to_string();
                let binding = bindings
                    .iter()
                    .filter(|binding| {
                        binding.identifier == identifier
                            && binding.visible_at <= statement.end
                            && binding.scope.start <= statement.start
                            && statement.end <= binding.scope.end
                            && matches!(
                                binding.capture,
                                WatchCapture::TypedSnapshot
                                    | WatchCapture::DisplayScalar
                                    | WatchCapture::DisplayString
                            )
                    })
                    .max_by_key(|binding| binding.visible_at)?;
                Some(binding.identifier.clone())
            }
            syn::Expr::Paren(paren) => safe_value(&paren.expr, bindings, statement),
            syn::Expr::Group(group) => safe_value(&group.expr, bindings, statement),
            syn::Expr::Tuple(tuple) if !tuple.elems.is_empty() && tuple.elems.len() <= 8 => {
                let elements = tuple
                    .elems
                    .iter()
                    .map(|element| {
                        safe_value(element, bindings, statement).map(|value| format!("&({value})"))
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(format!(
                    "({}{})",
                    elements.join(", "),
                    if elements.len() == 1 { "," } else { "" }
                ))
            }
            syn::Expr::Array(array) if !array.elems.is_empty() => {
                let elements = array
                    .elems
                    .iter()
                    .map(|element| {
                        safe_value(element, bindings, statement).map(|value| format!("&({value})"))
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(format!("[{}]", elements.join(", ")))
            }
            syn::Expr::Unary(unary)
                if matches!(unary.op, syn::UnOp::Neg(_))
                    && matches!(&*unary.expr, syn::Expr::Lit(literal) if matches!(literal.lit, syn::Lit::Int(_) | syn::Lit::Float(_))) =>
            {
                Some(unary.to_token_stream().to_string())
            }
            _ => None,
        }
    }

    safe_value(expression, bindings, statement)
}

fn rust_string(value: &str) -> String {
    format!("{value:?}")
}

#[expect(clippy::too_many_arguments, reason = "Carries source spans and the selected graph watch context")]
fn graph_watch_calls(
    runtime: &str,
    function_id: &str,
    call_id: &str,
    node_id: NodeId,
    statement: &Range<usize>,
    watches: &[TraceWatch],
    bindings: &[WatchBinding],
    debug_types: &BTreeSet<String>,
    trace_types: &BTreeSet<String>,
) -> String {
    watches
        .iter()
        .filter(|watch| watch.node_id == node_id && watch.function_id == function_id)
        .filter_map(|watch| {
            graph_watch_capture(
                runtime,
                watch,
                bindings,
                statement,
                debug_types,
                trace_types,
            )
        })
        .map(|binding| {
            watch_call(
                runtime,
                &rust_string(function_id),
                Some(node_id.0 as u64),
                call_id,
                &binding,
            )
        })
        .collect::<String>()
}

pub fn generated_trace_snapshot_types(file: &syn::File) -> BTreeSet<String> {
    file.items
        .iter()
        .filter_map(|item| match item {
            syn::Item::Struct(item) => Some(item.ident.to_string()),
            syn::Item::Enum(item) => Some(item.ident.to_string()),
            _ => None,
        })
        .collect()
}

pub fn generated_trace_snapshot_aliases(
    file: &syn::File,
    known_types: &BTreeSet<String>,
) -> BTreeSet<String> {
    use syn::visit::Visit;

    fn imported_aliases(
        tree: &syn::UseTree,
        known_types: &BTreeSet<String>,
        aliases: &mut BTreeSet<String>,
    ) {
        match tree {
            syn::UseTree::Path(path) => imported_aliases(&path.tree, known_types, aliases),
            syn::UseTree::Name(name) => {
                let target = name.ident.to_string();
                if known_types.contains(&target) {
                    aliases.insert(target);
                }
            }
            syn::UseTree::Rename(rename) => {
                let target = rename.ident.to_string();
                if known_types.contains(&target) {
                    aliases.insert(rename.rename.to_string());
                }
            }
            syn::UseTree::Group(group) => {
                for item in &group.items {
                    imported_aliases(item, known_types, aliases);
                }
            }
            syn::UseTree::Glob(_) => {}
        }
    }

    struct Uses<'a> {
        known_types: &'a BTreeSet<String>,
        aliases: BTreeSet<String>,
    }
    impl<'ast> Visit<'ast> for Uses<'_> {
        fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
            imported_aliases(&item.tree, self.known_types, &mut self.aliases);
            syn::visit::visit_item_use(self, item);
        }
    }

    let mut aliases = BTreeSet::new();
    for item in &file.items {
        if let syn::Item::Type(item) = item
            && supports_trace_snapshot_type(&item.ty, known_types)
        {
            aliases.insert(item.ident.to_string());
        }
    }
    let mut uses = Uses {
        known_types,
        aliases: BTreeSet::new(),
    };
    uses.visit_file(file);
    aliases.extend(uses.aliases);
    aliases
}

fn trace_snapshot_field(
    runtime: &str,
    name: &str,
    expression: &str,
    ty: &syn::Type,
    trace_types: &BTreeSet<String>,
) -> String {
    let value = if secret_watch_name(name) {
        format!("{runtime}::TraceValueSnapshot::leaf(\"redacted\", \"[redacted]\")")
    } else if supports_trace_snapshot_type(ty, trace_types) {
        format!("{runtime}::TraceSnapshot::trace_snapshot({expression}, budget, depth + 1)")
    } else {
        format!(
            "{runtime}::TraceValueSnapshot::leaf(std::any::type_name_of_val({expression}), \"<opaque>\")"
        )
    };
    format!(
        "{runtime}::TraceValueField {{ name: {:?}.into(), value: {value} }}",
        name
    )
}

fn static_vector_field(ty: &syn::Type, generics: &syn::Generics) -> bool {
    let syn::Type::Path(vector) = ty else {
        return false;
    };
    if vector.qself.is_some() {
        return false;
    }
    let segments = &vector.path.segments;
    let qualified = segments.len() == 3
        && (segments[0].ident == "std" || segments[0].ident == "alloc")
        && segments[1].ident == "vec"
        && segments
            .iter()
            .take(2)
            .all(|segment| segment.arguments.is_empty());
    if segments.len() != 1 && !qualified {
        return false;
    }
    let Some(segment) = segments.last() else {
        return false;
    };
    let syn::PathArguments::AngleBracketed(args) = &segment.arguments else {
        return false;
    };
    if segment.ident != "Vec" || args.args.len() != 1 {
        return false;
    }
    let Some(syn::GenericArgument::Type(syn::Type::Path(item))) = args.args.first() else {
        return false;
    };
    let Some(ident) = item.path.get_ident() else {
        return false;
    };
    let is_static = |bound: &syn::TypeParamBound| matches!(bound, syn::TypeParamBound::Lifetime(lt) if lt.ident == "static");
    generics.type_params().any(|param| {
        param.ident == *ident && (param.bounds.iter().any(is_static)
            || generics.where_clause.iter().flat_map(|clause| &clause.predicates).any(|predicate| {
                matches!(predicate, syn::WherePredicate::Type(pred)
                    if matches!(&pred.bounded_ty, syn::Type::Path(path) if path.path.is_ident(ident))
                        && pred.bounds.iter().any(is_static))
            }))
    })
}

fn trace_snapshot_struct_fields(
    generics: &syn::Generics,
    fields: &syn::Fields,
    runtime: &str,
    trace_types: &BTreeSet<String>,
) -> (Vec<String>, Vec<String>) {
    fields
        .iter()
        .enumerate()
        .filter(|(_, field)| {
            !field
                .ident
                .as_ref()
                .is_some_and(|ident| ident == "__rbp_debug_identity")
        })
        .map(|(index, field)| {
            let (name, expression) = field.ident.as_ref().map_or_else(
                || (index.to_string(), format!("&self.{index}")),
                |ident| (ident.to_string(), format!("&self.{ident}")),
            );
            let name = name.strip_prefix("r#").unwrap_or(&name);
            let child = trace_snapshot_field(runtime, name, &expression, &field.ty, trace_types);
            let selected = if secret_watch_name(name) {
                format!("::std::option::Option::Some({runtime}::TraceValueSnapshot::leaf(\"redacted\", \"[redacted]\"))")
            } else if supports_trace_snapshot_type(&field.ty, trace_types) {
                format!("{runtime}::TraceSnapshot::trace_selected({expression}, tail)")
            } else {
                let fallback = format!("{{ use {runtime}::InspectField as _; (&&&{runtime}::ReceiverSnapshot({expression})).inspect_field(tail) }}");
                if static_vector_field(&field.ty, generics) {
                    format!("{runtime}::inspect_static_vector({expression}, tail).or_else(|| {fallback})")
                } else {
                    fallback
                }
            };
            (child, format!("{name:?} => {selected},"))
        })
        .unzip()
}

fn trace_snapshot_generics(
    source: &syn::Generics,
    build_id: BuildId,
) -> (syn::Generics, BTreeSet<String>) {
    let module = quote::format_ident!("{}",runtime_module_name(build_id));
    let runtime_path: syn::Path = syn::parse_quote!(crate::#module);
    let mut generics = source.clone();
    let mut traceable_types = BTreeSet::new();
    for parameter in &source.params {
        if let syn::GenericParam::Type(parameter) = parameter {
            let ident = &parameter.ident;
            traceable_types.insert(ident.to_string());
            generics
                .make_where_clause()
                .predicates
                .push(syn::parse_quote!(#ident: #runtime_path::TraceSnapshot));
        }
    }
    (generics, traceable_types)
}

/// An opted-in struct from a direct path dependency. Only public scalar fields
/// with unconditional layout can be read without executing third-party code.
pub fn external_snapshot_impl(
    build: BuildId,
    dependency: &str,
    name: &str,
    source: &str,
) -> Option<String> {
    let package = syn::parse_str::<syn::Ident>(dependency).ok()?;
    let ident = syn::parse_str::<syn::Ident>(name).ok()?;
    let file = syn::parse_file(source).ok()?;
    let mut items = file.items.iter().filter_map(|item| match item {
        syn::Item::Struct(item) if item.ident == ident => Some(item),
        _ => None,
    });
    let item = items.next()?;
    if items.next().is_some()
        || !matches!(item.vis, syn::Visibility::Public(_))
        || !item.generics.params.is_empty()
        || item
            .attrs
            .iter()
            .any(|attr| !attr.path().is_ident("doc") && !attr.path().is_ident("derive"))
    {
        return None;
    }
    let syn::Fields::Named(named) = &item.fields else {
        return None;
    };
    let mut fields = named.clone();
    fields.named = named
        .named
        .iter()
        .filter(|field| {
            if !matches!(field.vis, syn::Visibility::Public(_))
                || field.attrs.iter().any(|a| !a.path().is_ident("doc"))
            {
                return false;
            }
            let syn::Type::Path(ty) = &field.ty else {
                return false;
            };
            ty.path.get_ident().is_some_and(|id| {
                matches!(
                    id.to_string().as_str(),
                    "u8" | "u16"
                        | "u32"
                        | "u64"
                        | "u128"
                        | "usize"
                        | "i8"
                        | "i16"
                        | "i32"
                        | "i64"
                        | "i128"
                        | "isize"
                        | "bool"
                        | "char"
                        | "f32"
                        | "f64"
                )
            })
        })
        .take(64)
        .cloned()
        .collect();
    if fields.named.is_empty() {
        return None;
    }
    let runtime = runtime_path(build);
    let (children, members) = trace_snapshot_struct_fields(
        &item.generics,
        &syn::Fields::Named(fields),
        &runtime,
        &BTreeSet::new(),
    );
    let children = children.join(",");
    let members = members.join(" ");
    Some(format!(
        r#"
        impl {runtime}::TraceSnapshot for ::{package}::{ident} {{
            fn trace_member(&self, field: &str, tail: &[&str]) -> ::std::option::Option<{runtime}::TraceValueSnapshot> {{
                match field {{ {members} _ => ::std::option::Option::None }}
            }}
            fn trace_snapshot(&self, budget: &mut {runtime}::TraceSnapshotBudget, depth: usize) -> {runtime}::TraceValueSnapshot {{
                if !budget.take(depth) {{ return {runtime}::TraceValueSnapshot::truncated(::std::any::type_name::<Self>()); }}
                {runtime}::TraceValueSnapshot {{
                    type_name: ::std::any::type_name::<Self>().into(),
                    display: "{ident}".into(), children: ::std::vec![{children}]
                }}
            }}
        }}
    "#
    ))
}

fn trace_snapshot_impls(
    file: &syn::File,
    build_id: BuildId,
    trace_types: &BTreeSet<String>,
) -> String {
    use quote::ToTokens;

    let runtime = runtime_path(build_id);
    let mut implementations = String::new();
    for item in &file.items {
        match item {
            syn::Item::Struct(item) if trace_types.contains(&item.ident.to_string()) => {
                let name = &item.ident;
                let (generics, generic_trace_types) =
                    trace_snapshot_generics(&item.generics, build_id);
                if !generic_trace_types.is_empty() {
                    let concrete = trace_types
                        .difference(&generic_trace_types)
                        .cloned()
                        .collect();
                    let (_, fields) = trace_snapshot_struct_fields(
                        &item.generics,
                        &item.fields,
                        &runtime,
                        &concrete,
                    );
                    let (params, args, clause) = item.generics.split_for_impl();
                    implementations.push_str(&format!(
                        "impl {} {runtime}::PartialReceiver for {name}{} {} {{ fn partial_field(&self, field: &str, tail: &[&str]) -> ::std::option::Option<{runtime}::TraceValueSnapshot> {{ let _ = tail; match field {{ {} _ => ::std::option::Option::None }} }} }}\n",
                        params.to_token_stream(),args.to_token_stream(),clause.to_token_stream(),fields.join(" ")
                    ));
                }
                let mut field_trace_types = trace_types.clone();
                field_trace_types.extend(generic_trace_types);
                let (children, members) = trace_snapshot_struct_fields(
                    &item.generics,
                    &item.fields,
                    &runtime,
                    &field_trace_types,
                );
                let children = children.join(",");
                let members = members.join(" ");
                let (impl_generics, type_generics, where_clause) = generics.split_for_impl();
                implementations.push_str(&format!(
                    "impl {} {runtime}::TraceSnapshot for {name}{} {} {{ fn trace_member(&self, field: &str, tail: &[&str]) -> ::std::option::Option<{runtime}::TraceValueSnapshot> {{ let _ = tail; match field {{ {members} _ => ::std::option::Option::None }} }} fn trace_snapshot(&self, budget: &mut {runtime}::TraceSnapshotBudget, depth: usize) -> {runtime}::TraceValueSnapshot {{ if !budget.take(depth) {{ return {runtime}::TraceValueSnapshot::truncated(std::any::type_name::<Self>()); }} {runtime}::TraceValueSnapshot {{ type_name: std::any::type_name::<Self>().into(), display: {:?}.into(), children: vec![{children}] }} }} }}\n",
                    impl_generics.to_token_stream(),
                    type_generics.to_token_stream(),
                    where_clause.map_or_else(String::new, |clause| clause.to_token_stream().to_string()),
                    name.to_string(),
                ));
            }
            syn::Item::Enum(item) if trace_types.contains(&item.ident.to_string()) => {
                let name = &item.ident;
                let (generics, generic_trace_types) =
                    trace_snapshot_generics(&item.generics, build_id);
                let mut field_trace_types = trace_types.clone();
                field_trace_types.extend(generic_trace_types);
                let arms = item
                    .variants
                    .iter()
                    .map(|variant| {
                        let variant_name = &variant.ident;
                        let display = variant_name.to_string();
                        match &variant.fields {
                            syn::Fields::Unit => format!(
                                "Self::{variant_name} => {runtime}::TraceValueSnapshot {{ type_name: std::any::type_name::<Self>().into(), display: {display:?}.into(), children: Vec::new() }}"
                            ),
                            syn::Fields::Unnamed(fields) => {
                                let bindings = (0..fields.unnamed.len())
                                    .map(|index| format!("__rbp_field_{index}"))
                                    .collect::<Vec<_>>();
                                let pattern = bindings.join(",");
                                let children = fields
                                    .unnamed
                                    .iter()
                                    .zip(&bindings)
                                    .enumerate()
                                    .map(|(index, (field, binding))| {
                                        trace_snapshot_field(
                                            &runtime,
                                            &index.to_string(),
                                            binding,
                                            &field.ty,
                                            &field_trace_types,
                                        )
                                    })
                                    .collect::<Vec<_>>()
                                    .join(",");
                                format!(
                                    "Self::{variant_name}({pattern}) => {runtime}::TraceValueSnapshot {{ type_name: std::any::type_name::<Self>().into(), display: {display:?}.into(), children: vec![{children}] }}"
                                )
                            }
                            syn::Fields::Named(fields) => {
                                let bindings = fields
                                    .named
                                    .iter()
                                    .enumerate()
                                    .filter_map(|(index, field)| {
                                        field.ident.as_ref().map(|ident| {
                                            format!("{ident}: __rbp_field_{index}")
                                        })
                                    })
                                    .collect::<Vec<_>>();
                                let pattern = bindings.join(",");
                                let children = fields
                                    .named
                                    .iter()
                                    .enumerate()
                                    .map(|(index, field)| {
                                        let binding = format!("__rbp_field_{index}");
                                        trace_snapshot_field(
                                            &runtime,
                                            &field.ident.as_ref().map(ToTokens::to_token_stream).map_or_else(String::new, |ident| ident.to_string().trim_start_matches("r#").to_owned()),
                                            &binding,
                                            &field.ty,
                                            &field_trace_types,
                                        )
                                    })
                                    .collect::<Vec<_>>()
                                    .join(",");
                                format!(
                                    "Self::{variant_name} {{{pattern}}} => {runtime}::TraceValueSnapshot {{ type_name: std::any::type_name::<Self>().into(), display: {display:?}.into(), children: vec![{children}] }}"
                                )
                            }
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                let (impl_generics, type_generics, where_clause) = generics.split_for_impl();
                implementations.push_str(&format!(
                    "impl {} {runtime}::TraceSnapshot for {name}{} {} {{ fn trace_snapshot(&self, budget: &mut {runtime}::TraceSnapshotBudget, depth: usize) -> {runtime}::TraceValueSnapshot {{ if !budget.take(depth) {{ return {runtime}::TraceValueSnapshot::truncated(std::any::type_name::<Self>()); }} match self {{ {arms} }} }} }}\n",
                    impl_generics.to_token_stream(),
                    type_generics.to_token_stream(),
                    where_clause.map_or_else(String::new, |clause| clause.to_token_stream().to_string()),
                ));
            }
            _ => {}
        }
    }
    implementations
}

fn shift_range(range: &mut Range<usize>, edits: &[(Range<usize>, String)]) {
    range.start = shift_offset(range.start, edits);
    range.end = shift_offset(range.end, edits);
}

fn shift_offset(offset: usize, edits: &[(Range<usize>, String)]) -> usize {
    let delta = edits
        .iter()
        .filter(|(range, _)| range.end <= offset)
        .map(|(range, replacement)| replacement.len() as i128 - range.len() as i128)
        .sum::<i128>();
    (offset as i128 + delta).max(0) as usize
}

fn instrument_code_inner(
    code: &str,
    trace_map: &TraceMap,
    inject_runtime: bool,
    runtime_file: Option<&Path>,
    stable_debug_object_types: &BTreeSet<String>,
    workspace_trace_types: Option<&BTreeSet<String>>,
) -> Result<String> {
    use std::collections::BTreeMap;
    use syn::{spanned::Spanned, visit::Visit};

    let identity_edits = stable_identity_source_edits(code, trace_map, stable_debug_object_types);
    if !identity_edits.is_empty() {
        let mut prepared = code.to_owned();
        for (range, replacement) in identity_edits.iter().rev() {
            prepared.replace_range(range.clone(), replacement);
        }
        let mut adjusted = trace_map.clone();
        for function in &mut adjusted.functions {
            shift_range(&mut function.source_range, &identity_edits);
            for node in &mut function.nodes {
                shift_range(&mut node.source_range, &identity_edits);
            }
        }
        return instrument_code_inner(
            &prepared,
            &adjusted,
            inject_runtime,
            runtime_file,
            stable_debug_object_types,
            workspace_trace_types,
        );
    }

    struct Instrumenter<'a> {
        code: &'a str,
        trace_map: &'a TraceMap,
        debug_types: &'a BTreeSet<String>,
        trace_types: &'a BTreeSet<String>,
        stable_debug_object_types: &'a BTreeSet<String>,
        edits: BTreeMap<usize, Vec<String>>,
        guard_index: usize,
        instrumented: bool,
    }

    struct WatchAssignment {
        name: String,
        range: Range<usize>,
        scope: Range<usize>,
    }

    struct WatchCollector<'a> {
        scopes: Vec<Range<usize>>,
        pattern_scopes: Vec<(String, Range<usize>)>,
        bindings: Vec<WatchBinding>,
        assignments: Vec<WatchAssignment>,
        code: &'a str,
        debug_types: &'a BTreeSet<String>,
        trace_types: &'a BTreeSet<String>,
    }

    impl WatchCollector<'_> {
        fn record_pattern(&mut self, pattern: &syn::Pat, scope: Range<usize>) {
            for ident in pattern_identifiers(pattern) {
                self.pattern_scopes
                    .push((display_ident(&ident), scope.clone()));
            }
        }

        fn record_condition(&mut self, expr: &syn::Expr, body: &syn::Block) {
            match expr {
                syn::Expr::Let(binding) => {
                    self.record_pattern(&binding.pat, body.span().byte_range())
                }
                syn::Expr::Binary(binary) if matches!(binary.op, syn::BinOp::And(_)) => {
                    self.record_condition(&binary.left, body);
                    self.record_condition(&binary.right, body);
                }
                _ => {}
            }
        }
    }

    impl<'ast> Visit<'ast> for WatchCollector<'_> {
        fn visit_arm(&mut self, arm: &'ast syn::Arm) {
            self.record_pattern(&arm.pat, arm.body.span().byte_range());
            syn::visit::visit_arm(self, arm);
        }

        fn visit_expr_for_loop(&mut self, expr: &'ast syn::ExprForLoop) {
            self.record_pattern(&expr.pat, expr.body.span().byte_range());
            syn::visit::visit_expr_for_loop(self, expr);
        }

        fn visit_expr_closure(&mut self, expr: &'ast syn::ExprClosure) {
            for input in &expr.inputs {
                self.record_pattern(input, expr.body.span().byte_range());
            }
            syn::visit::visit_expr_closure(self, expr);
        }

        fn visit_expr_if(&mut self, expr: &'ast syn::ExprIf) {
            self.record_condition(&expr.cond, &expr.then_branch);
            syn::visit::visit_expr_if(self, expr);
        }

        fn visit_expr_while(&mut self, expr: &'ast syn::ExprWhile) {
            self.record_condition(&expr.cond, &expr.body);
            syn::visit::visit_expr_while(self, expr);
        }

        fn visit_block(&mut self, block: &'ast syn::Block) {
            self.scopes.push(block.span().byte_range());
            syn::visit::visit_block(self, block);
            self.scopes.pop();
        }

        fn visit_local(&mut self, local: &'ast syn::Local) {
            if let Some(scope) = self.scopes.last().cloned() {
                let range = local.span().byte_range();
                let (pattern, ty) = match &local.pat {
                    syn::Pat::Type(typed) => (typed.pat.as_ref(), Some(typed.ty.as_ref())),
                    pattern => (pattern, None),
                };
                self.bindings.extend(watch_bindings(
                    pattern,
                    ty,
                    local
                        .init
                        .as_ref()
                        .and_then(|initializer| inferred_watch_capture(&initializer.expr)),
                    local.init.is_some(),
                    scope,
                    range.end,
                    range,
                    self.code,
                    self.debug_types,
                    self.trace_types,
                ));
            }
            syn::visit::visit_local(self, local);
        }

        fn visit_stmt(&mut self, statement: &'ast syn::Stmt) {
            let assignment = match statement {
                syn::Stmt::Expr(expression, Some(_)) => match expression {
                    syn::Expr::Assign(assignment) => match assignment.left.as_ref() {
                        syn::Expr::Path(path)
                            if path.qself.is_none() && path.path.segments.len() == 1 =>
                        {
                            path.path.segments.first().map(|segment| {
                                (
                                    display_ident(&segment.ident),
                                    expression.span().byte_range(),
                                )
                            })
                        }
                        _ => None,
                    },
                    syn::Expr::Binary(binary)
                        if matches!(
                            &binary.op,
                            syn::BinOp::AddAssign(_)
                                | syn::BinOp::SubAssign(_)
                                | syn::BinOp::MulAssign(_)
                                | syn::BinOp::DivAssign(_)
                                | syn::BinOp::RemAssign(_)
                                | syn::BinOp::BitXorAssign(_)
                                | syn::BinOp::BitAndAssign(_)
                                | syn::BinOp::BitOrAssign(_)
                                | syn::BinOp::ShlAssign(_)
                                | syn::BinOp::ShrAssign(_)
                        ) =>
                    {
                        match binary.left.as_ref() {
                            syn::Expr::Path(path)
                                if path.qself.is_none() && path.path.segments.len() == 1 =>
                            {
                                path.path.segments.first().map(|segment| {
                                    (
                                        display_ident(&segment.ident),
                                        expression.span().byte_range(),
                                    )
                                })
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                },
                _ => None,
            };
            if let (Some(scope), Some((name, range))) = (self.scopes.last(), assignment) {
                self.assignments.push(WatchAssignment {
                    name,
                    range,
                    scope: scope.clone(),
                });
            }
            syn::visit::visit_stmt(self, statement);
        }

        fn visit_item_fn(&mut self, _: &'ast syn::ItemFn) {}

        fn visit_impl_item_fn(&mut self, _: &'ast syn::ImplItemFn) {}

        fn visit_trait_item_fn(&mut self, _: &'ast syn::TraitItemFn) {}
    }

    impl Instrumenter<'_> {
        fn add(&mut self, offset: usize, text: impl Into<String>) {
            self.edits.entry(offset).or_default().push(text.into());
        }

        fn function_for(&self, name: &str, range: Range<usize>) -> Option<&TraceFunction> {
            self.trace_map
                .functions
                .iter()
                .find(|function| function.name == name && overlaps(&function.source_range, &range))
                .or_else(|| {
                    self.trace_map
                        .functions
                        .iter()
                        .find(|function| function.name == name)
                })
        }

        fn instrument_function(
            &mut self,
            signature: &syn::Signature,
            block: &syn::Block,
            function_range: Range<usize>,
            owner_type: Option<&str>,
        ) {
            if signature.constness.is_some() {
                return;
            }
            let Some(trace_function) = self
                .function_for(&signature.ident.to_string(), function_range.clone())
                .cloned()
            else {
                return;
            };
            let open = block.brace_token.span.open().byte_range().end;
            let close = block.brace_token.span.close().byte_range().start;
            if open > self.code.len() || close > self.code.len() {
                return;
            }
            let body_start = block
                .stmts
                .first()
                .map(|statement| statement.span().byte_range().start)
                .unwrap_or(close);
            let root_scope = block.span().byte_range();
            let mut parameter_bindings = Vec::new();
            for input in &signature.inputs {
                if let syn::FnArg::Typed(input) = input {
                    parameter_bindings.extend(watch_bindings(
                        &input.pat,
                        Some(&input.ty),
                        None,
                        true,
                        root_scope.clone(),
                        open,
                        input.pat.span().byte_range(),
                        self.code,
                        self.debug_types,
                        self.trace_types,
                    ));
                }
            }
            let runtime = runtime_path(self.trace_map.build_id);
            let function_id = rust_string(&trace_function.id);
            let mut prefix = String::new();
            if signature.asyncness.is_some() {
                prefix.push_str(&format!("{runtime}::trace_future(async move {{ "));
            }
            if signature.ident == "main" {
                prefix.push_str(&format!("{runtime}::install_panic_hook(); "));
            }
            let guard_index = self.guard_index;
            if let Some(receiver) = signature
                .receiver()
                .filter(|receiver| receiver.colon_token.is_none())
            {
                let receiver_expression = if receiver.reference.is_some() {
                    "self"
                } else {
                    "&self"
                };
                if owner_type.is_some_and(|owner| self.stable_debug_object_types.contains(owner)) {
                    prefix.push_str(&format!(
                        "let _rbp_debug_object_guard_{guard_index} = {runtime}::enter_debug_object_with_id(self.__rbp_debug_identity.id(), {receiver_expression}); "
                    ));
                } else {
                    prefix.push_str(&format!(
                        "let _rbp_debug_object_guard_{guard_index} = {runtime}::enter_debug_object({receiver_expression}); "
                    ));
                }
            }
            let function_guard = format!("_rbp_function_guard_{guard_index}");
            let function_call_id = format!("_rbp_function_call_id_{guard_index}");
            let function_task_id = format!("_rbp_function_task_id_{guard_index}");
            self.guard_index += 1;
            prefix.push_str(&format!(
                "let {function_guard} = {runtime}::enter_function({function_id}); let {function_call_id} = {function_guard}.call_id(); let {function_task_id} = {function_guard}.task_id(); "
            ));
            if let Some(receiver) = signature.receiver().filter(|r| r.colon_token.is_none()) {
                let borrowed = if receiver.reference.is_some() {
                    "&*self"
                } else {
                    "&self"
                };
                prefix.push_str(&format!(
                    "{{ use {runtime}::CaptureReceiver as _; (&{runtime}::ReceiverSnapshot({borrowed})).capture_receiver({function_id}, {function_call_id}); }} "
                ));
            }
            for binding in &parameter_bindings {
                prefix.push_str(&watch_call(
                    &runtime,
                    &function_id,
                    None,
                    &function_call_id,
                    binding,
                ));
            }
            self.add(body_start, prefix);
            self.instrumented = true;

            let mut async_scopes = AsyncScopeCollector {
                runtime: runtime.clone(),
                edits: Vec::new(),
            };
            async_scopes.visit_block(block);
            let body_range = block.span().byte_range();
            let mut collector = StatementCollector::default();
            collector.visit_block(block);
            let statement_starts = collector
                .statements
                .iter()
                .map(|range| range.start)
                .collect::<BTreeSet<_>>();
            let nodes = trace_function
                .nodes
                .iter()
                .filter(|node| {
                    node.source_range.start >= body_range.start
                        && node.source_range.end <= body_range.end
                        && node.source_range.end <= self.code.len()
                        && (starts_at_statement(self.code, &node.source_range)
                            || statement_starts
                                .contains(&trim_range(self.code, &node.source_range).start))
                })
                .collect::<Vec<_>>();
            let mut tail_groups = BTreeMap::<(usize, usize), Vec<(String, String, String)>>::new();
            let mut watch_collector = WatchCollector {
                scopes: Vec::new(),
                pattern_scopes: Vec::new(),
                bindings: parameter_bindings,
                assignments: Vec::new(),
                code: self.code,
                debug_types: self.debug_types,
                trace_types: self.trace_types,
            };
            // Register a shared receiver only for explicit graph watches.
            // ReceiverSnapshot falls back to unavailable for unbounded generics.
            if signature.receiver().is_some_and(|r| {
                r.reference.is_some() && r.mutability.is_none() && r.colon_token.is_none()
            }) {
                watch_collector.bindings.push(WatchBinding {
                    name: "self".into(),
                    identifier: "self".into(),
                    scope: root_scope.clone(),
                    visible_at: open,
                    source_range: open..open,
                    capture: WatchCapture::ReceiverPath,
                    field_path: None,
                    index_local: false,
                });
            }
            watch_collector.visit_block(block);
            // An inline initializer has no statement guard of its own.
            // Reuse its actual result after the let, even for overloaded Index.
            // Never execute the initializer a second time or inspect a partial span.
            for watch in self
                .trace_map
                .watches
                .iter()
                .filter(|w| w.function_id == trace_function.id && w.output && !w.trace_only)
            {
                for node in trace_function
                    .nodes
                    .iter()
                    .filter(|n| n.id == watch.node_id)
                {
                    let span = trim_range(self.code, &node.source_range);
                    let Some(statement) = collector.initializers.get(&(span.start, span.end))
                    else {
                        continue;
                    };
                    let Some(binding) = watch_collector.bindings.iter().find(|b| {
                        b.source_range == *statement
                            && matches!(
                                b.capture,
                                WatchCapture::TypedSnapshot | WatchCapture::Redacted
                            )
                    }) else {
                        continue;
                    };
                    if starts_at_statement(self.code, &span) {
                        continue;
                    }
                    let mut result = binding.clone();
                    result.name = watch.name.clone();
                    if secret_watch_name(&watch.name) {
                        result.capture = WatchCapture::Redacted;
                    }
                    self.add(
                        binding.visible_at,
                        watch_call(
                            &runtime,
                            &function_id,
                            Some(node.id.0 as u64),
                            &function_call_id,
                            &result,
                        ),
                    );
                    self.instrumented = true;
                }
            }
            for watch in self
                .trace_map
                .watches
                .iter()
                .filter(|watch| watch.function_id == trace_function.id && watch.trace_only)
            {
                let capture = watch
                    .type_name
                    .as_deref()
                    .and_then(|type_name| syn::parse_str::<syn::Type>(type_name).ok())
                    .map(|ty| simple_watch_type(&ty, self.debug_types, self.trace_types))
                    .filter(|capture| {
                        !matches!(capture, WatchCapture::Unsupported | WatchCapture::Redacted)
                    })
                    .unwrap_or(WatchCapture::OpaqueSnapshot);
                for node in trace_function
                    .nodes
                    .iter()
                    .filter(|node| node.id == watch.node_id)
                {
                    let range = trim_range(self.code, &node.source_range);
                    if range.is_empty()
                        || range.start < body_start
                        || range.end > close
                        || range.end > self.code.len()
                    {
                        continue;
                    }
                    let value = format!("_rbp_watch_value_{}", self.guard_index);
                    let guard = format!("_rbp_watch_node_guard_{}", self.guard_index);
                    self.guard_index += 1;
                    let binding = WatchBinding {
                        name: watch.name.clone(),
                        identifier: value.clone(),
                        scope: range.clone(),
                        visible_at: range.end,
                        source_range: range.clone(),
                        capture,
                        field_path: None,
                        index_local: false,
                    };
                    let watch_call = watch_call(
                        &runtime,
                        &function_id,
                        Some(watch.node_id.0 as u64),
                        &function_call_id,
                        &binding,
                    );
                    let enter = if starts_at_statement(self.code, &range) {
                        String::new()
                    } else {
                        format!(
                            "let {guard} = {runtime}::enter_node_guard({function_id}, {}, {function_call_id}, {function_task_id}); ",
                            watch.node_id.0
                        )
                    };
                    let finish = if enter.is_empty() {
                        String::new()
                    } else {
                        format!(" #[allow(unreachable_code)] {{ {guard}.finish(); }}")
                    };
                    self.add(range.start, format!("{{ {enter}let {value} = ("));
                    self.add(range.end, format!(");{watch_call}{finish} {value} }}"));
                    self.instrumented = true;
                }
            }
            for binding in watch_collector
                .bindings
                .iter()
                .filter(|binding| binding.visible_at != open)
            {
                if matches!(binding.capture, WatchCapture::Unsupported) {
                    continue;
                }
                let node_id = trace_node_for_range(&trace_function, &binding.source_range);
                self.add(
                    binding.visible_at,
                    watch_call(&runtime, &function_id, node_id, &function_call_id, binding),
                );
                self.instrumented = true;
            }
            for assignment in &watch_collector.assignments {
                let Some(statement) = collector
                    .statements
                    .iter()
                    .filter(|range| {
                        range.start <= assignment.range.start && assignment.range.end <= range.end
                    })
                    .min_by_key(|range| range.len())
                else {
                    continue;
                };
                let Some(binding) = watch_collector
                    .bindings
                    .iter()
                    .filter(|binding| {
                        binding.name == assignment.name
                            && binding.scope.start <= assignment.scope.start
                            && assignment.scope.end <= binding.scope.end
                            && binding.visible_at <= assignment.range.start
                    })
                    .max_by_key(|binding| binding.visible_at)
                else {
                    continue;
                };
                if matches!(binding.capture, WatchCapture::Unsupported) {
                    continue;
                }
                // A pattern may hide an outer variable with a completely different type.
                if watch_collector.pattern_scopes.iter().any(|(name, scope)| {
                    name == &assignment.name
                        && binding.visible_at < scope.start
                        && scope.contains(&assignment.range.start)
                }) {
                    continue;
                }
                let node_id = trace_node_for_range(&trace_function, statement);
                self.add(
                    statement.end,
                    watch_call(&runtime, &function_id, node_id, &function_call_id, binding),
                );
                self.instrumented = true;
            }
            if nodes.is_empty() {
                for (offset, text) in async_scopes.edits {
                    self.add(offset, text);
                }
                if signature.asyncness.is_some() {
                    self.add(close, "\n    }).await\n    ");
                }
                return;
            }

            let mut loops = LoopCollector::default();
            loops.visit_block(block);
            // A parent statement can span an entire nested control-flow graph.
            // Attribute each decision to its innermost mapped node only.
            let owner = |token: &Range<usize>| {
                trace_function
                    .nodes
                    .iter()
                    .filter(|node| node_covers_token(&node.source_range, token))
                    .min_by_key(|node| node.source_range.len())
            };
            let mut branches = BranchCollector::default();
            branches.visit_block(block);
            let mut conditional_nodes = BTreeMap::new();
            for parent in &branches.ifs {
                if let Some(syn::Expr::If(nested)) = parent.otherwise
                    && let Some(node) = owner(&nested.if_token.span().byte_range())
                    && !node_covers_token(&node.source_range, &parent.token)
                {
                    let decision = owner(&parent.token)
                        .filter(|_| contains_let_expression(parent.condition))
                        .map(|parent| {
                            format!(
                                "{runtime}::branch({function_id}, {}, {function_call_id}, false); ",
                                parent.id.0
                            )
                        })
                        .unwrap_or_default();
                    conditional_nodes.insert(
                        (node.id, node.source_range.start),
                        (nested.span().byte_range(), decision),
                    );
                }
            }
            let mut conditional_guards = BTreeMap::new();
            let loop_nodes = loops
                .loops
                .iter()
                .filter_map(|expr| {
                    let node = owner(&expr.token)?;
                    Some(((node.id, node.source_range.start), expr))
                })
                .collect::<BTreeMap<_, _>>();
            let mut guarded_statements = BTreeSet::new();
            for node in nodes {
                let node_range = trim_range(self.code, &node.source_range);
                if let Some(loop_expression) = loop_nodes.get(&(node.id, node.source_range.start)) {
                    let runtime = runtime_path(self.trace_map.build_id);
                    let function_id = rust_string(&trace_function.id);
                    let node_guard = format!("_rbp_loop_guard_{}", self.guard_index);
                    self.guard_index += 1;
                    let body_open = loop_expression
                        .body
                        .brace_token
                        .span
                        .open()
                        .byte_range()
                        .end;
                    let body_close = loop_expression
                        .body
                        .brace_token
                        .span
                        .close()
                        .byte_range()
                        .start;
                    self.add(
                        body_open,
                        format!(
                            " let {node_guard} = {runtime}::enter_node_guard({function_id}, {}, {function_call_id}, {function_task_id}); ",
                            node.id.0
                        ),
                    );
                    let loop_body = body_open..body_close;
                    let watch_calls = graph_watch_calls(
                        &runtime,
                        &trace_function.id,
                        &function_call_id,
                        node.id,
                        &loop_body,
                        &self.trace_map.watches,
                        &watch_collector.bindings,
                        self.debug_types,
                        self.trace_types,
                    );
                    if !watch_calls.is_empty() {
                        self.add(body_close, watch_calls);
                    }
                    // Log real control transfers without evaluating a pattern or iterator twice.
                    // An exit after the statement is skipped on return, panic or an outer jump.
                    let after = collector.loop_exits.get(&body_close);
                    if after.is_some()
                        || loop_expression
                            .condition
                            .is_none_or(contains_let_expression)
                    {
                        self.add(
                            body_open,
                            format!(
                                " {runtime}::branch({function_id}, {}, {function_call_id}, true); ",
                                node.id.0
                            ),
                        );
                        if let Some(&offset) = after {
                            self.add(offset, format!(
                                " #[allow(unreachable_code)] {{ {runtime}::branch({function_id}, {}, {function_call_id}, false); }} ",
                                node.id.0
                            ));
                        }
                    } else if let Some(condition) = loop_expression.condition {
                        let condition = condition.span().byte_range();
                        self.add(
                            condition.start,
                            format!(
                                "{runtime}::branch({function_id}, {}, {function_call_id}, ",
                                node.id.0
                            ),
                        );
                        self.add(condition.end, ")".to_owned());
                    }
                    self.instrumented = true;
                    continue;
                }
                let statement = collector
                    .statements
                    .iter()
                    .filter(|range| range.start <= node_range.start && node_range.end <= range.end)
                    .min_by_key(|range| range.len());
                let Some(statement) = statement else {
                    continue;
                };
                // A macro or a multiline node may own several spans in one statement.
                if !guarded_statements.insert((node.id, statement.start, statement.end)) {
                    continue;
                }
                let runtime = runtime_path(self.trace_map.build_id);
                let function_id = rust_string(&trace_function.id);
                let node_guard = format!("_rbp_node_guard_{}", self.guard_index);
                self.guard_index += 1;
                let watch_calls = graph_watch_calls(
                    &runtime,
                    &trace_function.id,
                    &function_call_id,
                    node.id,
                    statement,
                    &self.trace_map.watches,
                    &watch_collector.bindings,
                    self.debug_types,
                    self.trace_types,
                );
                let is_tail = collector
                    .tail_expressions
                    .iter()
                    .any(|tail| tail == statement);
                let node_guard_start = format!(
                    "let {node_guard} = {runtime}::enter_node_guard({function_id}, {}, {function_call_id}, {function_task_id}); ",
                    node.id.0,
                );
                if let Some((range, decision)) =
                    conditional_nodes.get(&(node.id, node.source_range.start))
                {
                    // An else-if shares its enclosing statement with the first if.
                    // Open the node only when control actually reaches this condition.
                    conditional_guards.insert(
                        range.start,
                        (
                            range.end,
                            format!("{decision}{node_guard_start}"),
                            watch_calls,
                            node_guard,
                        ),
                    );
                } else if collector.jumps.contains(statement) {
                    // Keep the jump last so let-else still diverges and return
                    // retains its never type. Guard::drop closes the node.
                    self.add(statement.start, node_guard_start);
                } else if is_tail {
                    tail_groups
                        .entry((statement.start, statement.end))
                        .or_default()
                        .push((node_guard_start, watch_calls, node_guard));
                } else {
                    self.add(statement.start, node_guard_start);
                    self.add(
                        statement.end,
                        format!(
                            "{watch_calls} #[allow(unreachable_code)] {{ {node_guard}.finish(); }}"
                        ),
                    );
                }
                self.instrumented = true;
            }
            for ((start, end), group) in tail_groups {
                let result_variable = format!("_rbp_tail_result_{}", self.guard_index);
                self.guard_index += 1;
                let mut guard_starts = String::new();
                let mut watch_calls = String::new();
                let mut guard_names = Vec::new();
                for (guard_start, watch_call, guard_name) in group {
                    guard_starts.push_str(&guard_start);
                    watch_calls.push_str(&watch_call);
                    guard_names.push(guard_name);
                }
                let guard_finishes = guard_names
                    .iter()
                    .rev()
                    .map(|name| format!("{name}.finish(); "))
                    .collect::<String>();
                self.add(start, format!("{guard_starts}{{ let {result_variable} = "));
                self.add(
                    end,
                    format!("; #[allow(unreachable_code)] {{ {watch_calls} {guard_finishes}{result_variable} }} }}"),
                );
            }

            for (&start, (end, guard_start, watches, guard)) in &conditional_guards {
                let result = format!("{guard}_result");
                self.add(start, format!("{{ {guard_start}let {result} = "));
                self.edits.entry(*end).or_default().insert(
                    0,
                    format!(
                        "; #[allow(unreachable_code)] {{ {watches} {guard}.finish(); {result} }} }}"
                    ),
                );
            }
            for local in branches.let_else {
                let Some(node) = owner(&local.let_token.span.byte_range()) else {
                    continue;
                };
                let Some((_, fallback)) =
                    local.init.as_ref().and_then(|init| init.diverge.as_ref())
                else {
                    continue;
                };
                let syn::Expr::Block(block) = fallback.as_ref() else {
                    continue;
                };
                // The fallback diverges. Only a successful binding reaches the semicolon.
                for (offset, matched) in [
                    (block.block.brace_token.span.open().byte_range().end, false),
                    (local.semi_token.span.byte_range().end, true),
                ] {
                    self.edits.entry(offset).or_default().insert(0, format!(
                        " {runtime}::branch({function_id}, {}, {function_call_id}, {matched}); ",
                        node.id.0
                    ));
                }
            }
            for branch in &branches.ifs {
                let Some(node) = owner(&branch.token) else {
                    continue;
                };
                if contains_let_expression(branch.condition) {
                    let record = |result: bool| {
                        format!(
                            " {runtime}::branch({function_id}, {}, {function_call_id}, {result}); ",
                            node.id.0
                        )
                    };
                    self.add(branch.then_start, record(true));
                    match branch.otherwise {
                        Some(syn::Expr::Block(block)) => {
                            self.add(
                                block.block.brace_token.span.open().byte_range().end,
                                record(false),
                            );
                        }
                        None => {
                            // Attach the else before any generated guard finishes at this offset.
                            self.edits
                                .entry(branch.then_end)
                                .or_default()
                                .insert(0, format!(" else {{ {} }}", record(false)));
                        }
                        Some(expr @ syn::Expr::If(_)) => {
                            // Keep pattern bindings in the nested condition's own scope.
                            let range = expr.span().byte_range();
                            if conditional_guards.contains_key(&range.start) {
                                continue;
                            }
                            self.edits
                                .entry(range.start)
                                .or_default()
                                .insert(0, format!("{{ {}", record(false)));
                            self.edits
                                .entry(range.end)
                                .or_default()
                                .insert(0, " }".into());
                        }
                        Some(_) => {}
                    }
                } else {
                    let runtime = runtime_path(self.trace_map.build_id);
                    let function_id = rust_string(&trace_function.id);
                    self.add(
                        branch.condition_range.start,
                        format!(
                            "{runtime}::branch({function_id}, {}, {function_call_id}, ",
                            node.id.0
                        ),
                    );
                    self.add(branch.condition_range.end, ")".to_owned());
                    self.instrumented = true;
                }
            }
            for branch in &branches.matches {
                let Some(node) = owner(&branch.token) else {
                    continue;
                };
                let runtime = runtime_path(self.trace_map.build_id);
                let function_id = rust_string(&trace_function.id);
                for (index, arm) in branch.arms.iter().enumerate() {
                    let body = arm.body.span().byte_range();
                    let arm_text = format!("{index}");
                    if let syn::Expr::Block(expression) = arm.body.as_ref() {
                        self.add(
                                expression.block.brace_token.span.open().byte_range().end,
                                format!(
                                    " {runtime}::branch_arm({function_id}, {}, {function_call_id}, {arm_text}); ",
                                    node.id.0
                                ),
                            );
                    } else {
                        self.add(
                                body.start,
                                format!(
                                    "{{ {runtime}::branch_arm({function_id}, {}, {function_call_id}, {arm_text}); ",
                                    node.id.0
                                ),
                            );
                        self.add(body.end, " }".to_owned());
                    }
                    self.instrumented = true;
                }
            }

            for (offset, text) in async_scopes.edits {
                self.add(offset, text);
            }
            if signature.asyncness.is_some() {
                self.add(close, "}).await ");
            }
        }
    }

    #[derive(Default)]
    struct StatementCollector {
        initializers: BTreeMap<(usize, usize), Range<usize>>,
        statements: Vec<Range<usize>>,
        tail_expressions: Vec<Range<usize>>,
        jumps: Vec<Range<usize>>,
        loop_exits: BTreeMap<usize, usize>,
    }
    impl<'ast> Visit<'ast> for StatementCollector {
        fn visit_block(&mut self, block: &'ast syn::Block) {
            if let Some(syn::Stmt::Expr(expression, None)) = block.stmts.last() {
                self.tail_expressions.push(expression.span().byte_range());
            }
            syn::visit::visit_block(self, block);
        }

        fn visit_stmt(&mut self, statement: &'ast syn::Stmt) {
            if let syn::Stmt::Local(local) = statement
                && let Some(init) = &local.init
            {
                let span = init.expr.span().byte_range();
                self.initializers
                    .insert((span.start, span.end), local.span().byte_range());
            }
            if let syn::Stmt::Expr(expr, semi) = statement {
                if matches!(expr, syn::Expr::Return(_) | syn::Expr::Continue(_) | syn::Expr::Break(_)) {
                    self.jumps.push(statement.span().byte_range());
                }
                let body = match expr {
                    syn::Expr::ForLoop(expr) => Some(&expr.body),
                    syn::Expr::While(expr) => Some(&expr.body),
                    // A tail loop can return a non-unit value via break.
                    syn::Expr::Loop(loop_expr)
                        if semi.is_some()
                            || !self.tail_expressions.contains(&expr.span().byte_range()) =>
                    {
                        Some(&loop_expr.body)
                    }
                    _ => None,
                };
                if let Some(body) = body {
                    self.loop_exits.insert(
                        body.brace_token.span.close().byte_range().start,
                        statement.span().byte_range().end,
                    );
                }
            }
            self.statements.push(statement.span().byte_range());
            syn::visit::visit_stmt(self, statement);
        }

        fn visit_item_fn(&mut self, _: &'ast syn::ItemFn) {}
    }

    #[derive(Clone)]
    struct IfBranch<'ast> {
        token: Range<usize>,
        condition: &'ast syn::Expr,
        condition_range: Range<usize>,
        then_start: usize,
        then_end: usize,
        otherwise: Option<&'ast syn::Expr>,
    }
    #[derive(Default)]
    struct MatchBranch<'ast> {
        token: Range<usize>,
        arms: Vec<&'ast syn::Arm>,
    }
    struct LoopBranch<'ast> {
        token: Range<usize>,
        body: &'ast syn::Block,
        condition: Option<&'ast syn::Expr>,
    }
    #[derive(Default)]
    struct LoopCollector<'ast> {
        loops: Vec<LoopBranch<'ast>>,
    }
    impl<'ast> Visit<'ast> for LoopCollector<'ast> {
        fn visit_expr_loop(&mut self, expression: &'ast syn::ExprLoop) {
            self.loops.push(LoopBranch {
                token: expression.loop_token.span().byte_range(),
                body: &expression.body,
                condition: None,
            });
            syn::visit::visit_expr_loop(self, expression);
        }

        fn visit_expr_while(&mut self, expression: &'ast syn::ExprWhile) {
            self.loops.push(LoopBranch {
                token: expression.while_token.span().byte_range(),
                body: &expression.body,
                condition: Some(&expression.cond),
            });
            syn::visit::visit_expr_while(self, expression);
        }

        fn visit_expr_for_loop(&mut self, expression: &'ast syn::ExprForLoop) {
            self.loops.push(LoopBranch {
                token: expression.for_token.span().byte_range(),
                body: &expression.body,
                condition: None,
            });
            syn::visit::visit_expr_for_loop(self, expression);
        }

        fn visit_item_fn(&mut self, _: &'ast syn::ItemFn) {}
    }
    #[derive(Default)]
    struct BranchCollector<'ast> {
        let_else: Vec<&'ast syn::Local>,
        ifs: Vec<IfBranch<'ast>>,
        matches: Vec<MatchBranch<'ast>>,
    }
    impl<'ast> Visit<'ast> for BranchCollector<'ast> {
        fn visit_local(&mut self, local: &'ast syn::Local) {
            if local
                .init
                .as_ref()
                .is_some_and(|init| init.diverge.is_some())
            {
                self.let_else.push(local);
            }
            syn::visit::visit_local(self, local);
        }

        fn visit_expr_if(&mut self, expression: &'ast syn::ExprIf) {
            self.ifs.push(IfBranch {
                token: expression.if_token.span().byte_range(),
                condition: &expression.cond,
                condition_range: expression.cond.span().byte_range(),
                then_start: expression
                    .then_branch
                    .brace_token
                    .span
                    .open()
                    .byte_range()
                    .end,
                then_end: expression
                    .then_branch
                    .brace_token
                    .span
                    .close()
                    .byte_range()
                    .end,
                otherwise: expression
                    .else_branch
                    .as_ref()
                    .map(|(_, expr)| expr.as_ref()),
            });
            syn::visit::visit_expr_if(self, expression);
        }

        fn visit_expr_match(&mut self, expression: &'ast syn::ExprMatch) {
            self.matches.push(MatchBranch {
                token: expression.match_token.span().byte_range(),
                arms: expression.arms.iter().collect(),
            });
            syn::visit::visit_expr_match(self, expression);
        }

        fn visit_item_fn(&mut self, _: &'ast syn::ItemFn) {}
    }

    #[derive(Default)]
    struct AsyncScopeCollector {
        runtime: String,
        edits: Vec<(usize, String)>,
    }
    impl<'ast> Visit<'ast> for AsyncScopeCollector {
        fn visit_expr_async(&mut self, expression: &'ast syn::ExprAsync) {
            let range = expression.span().byte_range();
            self.edits
                .push((range.start, format!("{}::trace_future(", self.runtime)));
            self.edits.push((range.end, ")".to_owned()));
            syn::visit::visit_expr_async(self, expression);
        }

        fn visit_expr_closure(&mut self, expression: &'ast syn::ExprClosure) {
            if expression.asyncness.is_some() {
                if let syn::Expr::Block(body) = expression.body.as_ref() {
                    self.edits.push((
                        body.block.brace_token.span.open().byte_range().end,
                        format!(" {}::trace_future(async {{", self.runtime),
                    ));
                    self.edits.push((
                        body.block.brace_token.span.close().byte_range().start,
                        "}).await ".to_owned(),
                    ));
                } else {
                    let range = expression.body.span().byte_range();
                    self.edits.push((
                        range.start,
                        format!("{}::trace_future(async {{", self.runtime),
                    ));
                    self.edits.push((range.end, "}).await".to_owned()));
                }
            }
            syn::visit::visit_expr_closure(self, expression);
        }

        fn visit_item_fn(&mut self, _: &'ast syn::ItemFn) {}

        fn visit_impl_item_fn(&mut self, _: &'ast syn::ImplItemFn) {}

        fn visit_trait_item_fn(&mut self, _: &'ast syn::TraitItemFn) {}
    }

    fn overlaps(left: &Range<usize>, right: &Range<usize>) -> bool {
        left.start < right.end && right.start < left.end
    }
    fn starts_at_statement(code: &str, range: &Range<usize>) -> bool {
        if range.start > range.end || range.end > code.len() {
            return false;
        }
        let line_start = code[..range.start]
            .rfind('\n')
            .map_or(0, |offset| offset + 1);
        code[line_start..range.start].trim().is_empty()
    }
    fn trim_range(code: &str, range: &Range<usize>) -> Range<usize> {
        if range.start > range.end || range.end > code.len() {
            return range.clone();
        }
        let slice = &code[range.clone()];
        let leading = slice.len() - slice.trim_start().len();
        let trailing = slice.trim_end().len();
        range.start + leading..range.start + trailing
    }
    fn node_covers_token(node: &Range<usize>, token: &Range<usize>) -> bool {
        node.start <= token.start && token.start < node.end
    }
    let parsed = syn::parse_file(code).context("Could not parse generated source for tracing")?;
    let mut debug_types = BTreeSet::new();
    fn derives_debug(attributes: &[syn::Attribute]) -> bool {
        attributes.iter().any(|attribute| {
            attribute.path().is_ident("derive")
                && attribute
                    .parse_args_with(
                        syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
                    )
                    .is_ok_and(|derives| {
                        derives.iter().any(|derive| {
                            derive
                                .segments
                                .last()
                                .is_some_and(|segment| segment.ident == "Debug")
                        })
                    })
        })
    }
    struct DebugTypeCollector<'a>(&'a mut BTreeSet<String>);
    impl<'ast> Visit<'ast> for DebugTypeCollector<'_> {
        fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
            if derives_debug(&item.attrs) {
                self.0.insert(item.ident.to_string());
            }
            syn::visit::visit_item_struct(self, item);
        }

        fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
            if derives_debug(&item.attrs) {
                self.0.insert(item.ident.to_string());
            }
            syn::visit::visit_item_enum(self, item);
        }

        fn visit_item_union(&mut self, item: &'ast syn::ItemUnion) {
            if derives_debug(&item.attrs) {
                self.0.insert(item.ident.to_string());
            }
            syn::visit::visit_item_union(self, item);
        }
    }
    DebugTypeCollector(&mut debug_types).visit_file(&parsed);
    let local_trace_types = generated_trace_snapshot_types(&parsed);
    let mut trace_types = workspace_trace_types.cloned().unwrap_or_default();
    trace_types.extend(local_trace_types.iter().cloned());
    let mut instrumenter = Instrumenter {
        code,
        trace_map,
        debug_types: &debug_types,
        trace_types: &trace_types,
        stable_debug_object_types,
        edits: BTreeMap::new(),
        guard_index: 0,
        instrumented: false,
    };

    struct FunctionVisitor<'a, 'b> {
        instrumenter: &'a mut Instrumenter<'b>,
        impl_owners: Vec<Option<String>>,
    }
    impl<'ast> Visit<'ast> for FunctionVisitor<'_, '_> {
        fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
            self.instrumenter.instrument_function(
                &function.sig,
                &function.block,
                function.span().byte_range(),
                None,
            );
            syn::visit::visit_item_fn(self, function);
        }

        fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
            let owner = match &*item.self_ty {
                syn::Type::Path(path) => path
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string()),
                _ => None,
            };
            self.impl_owners.push(owner);
            syn::visit::visit_item_impl(self, item);
            self.impl_owners.pop();
        }

        fn visit_impl_item_fn(&mut self, function: &'ast syn::ImplItemFn) {
            self.instrumenter.instrument_function(
                &function.sig,
                &function.block,
                function.span().byte_range(),
                self.impl_owners.last().and_then(Option::as_deref),
            );
            syn::visit::visit_impl_item_fn(self, function);
        }

        fn visit_trait_item_fn(&mut self, function: &'ast syn::TraitItemFn) {
            if let Some(block) = &function.default {
                self.instrumenter.instrument_function(
                    &function.sig,
                    block,
                    function.span().byte_range(),
                    None,
                );
            }
            syn::visit::visit_trait_item_fn(self, function);
        }
    }
    FunctionVisitor {
        instrumenter: &mut instrumenter,
        impl_owners: Vec::new(),
    }
    .visit_file(&parsed);
    if !instrumenter.instrumented && !inject_runtime && local_trace_types.is_empty() {
        return Ok(code.to_owned());
    }
    let mut instrumented = code.to_owned();
    for (offset, replacements) in instrumenter.edits.into_iter().rev() {
        if offset <= instrumented.len() {
            instrumented.insert_str(offset, &replacements.concat());
        }
    }
    let snapshot_impls = trace_snapshot_impls(&parsed, trace_map.build_id, &trace_types);
    if !snapshot_impls.is_empty() {
        if !instrumented.ends_with('\n') {
            instrumented.push('\n');
        }
        instrumented.push_str(&snapshot_impls);
    }
    if inject_runtime {
        let runtime = runtime_module_name(trace_map.build_id);
        if !instrumented.ends_with('\n') {
            instrumented.push('\n');
        }
        if let Some(runtime_file) = runtime_file {
            instrumented.push_str(&format!(
                "#[allow(dead_code)]\n#[path = {:?}]\nmod {runtime};\n",
                runtime_file.to_string_lossy()
            ));
        } else {
            let runtime_source = runtime_module_source(trace_map.build_id);
            instrumented.push_str(&format!(
                "#[allow(dead_code)]\nmod {runtime} {{\n{runtime_source}\n}}\n"
            ));
        }
    }
    // Verify all inserted hooks remain valid Rust before handing it to Cargo.
    syn::parse_file(&instrumented).context("Trace instrumentation produced invalid Rust source")?;
    Ok(instrumented)
}

pub fn runtime_module_source(build_id: BuildId) -> String {
    format!(
        "const BUILD_ID: &str = {:?};\n{}\n",
        build_id.to_string(),
        include_str!("trace_runtime.rs")
    )
}

fn runtime_module_name(build_id: BuildId) -> String {
    format!("__rust_blueprint_trace_{}", build_id)
}

fn runtime_path(build_id: BuildId) -> String {
    format!("crate::{}", runtime_module_name(build_id))
}

// Keep the embedded runtime checked by the IDE's normal Rust compilation too.
#[allow(dead_code)]
mod runtime_compile_check {
    const BUILD_ID: &str = "runtime-contract";
    include!("trace_runtime.rs");
    #[cfg(test)]
    include!("trace_runtime_tests.rs");
}

impl TraceMap {
    pub fn new() -> Self {
        Self {
            build_id: BuildId::fresh(),
            variable_reads: BTreeMap::new(),
            functions: Vec::new(),
            watches: Vec::new(),
        }
    }

    pub fn add_function(&mut self, mut function: TraceFunction) -> Result<()> {
        ensure!(!function.id.is_empty(), "Trace function ID cannot be empty");
        ensure!(
            function.source_range.start <= function.source_range.end,
            "Trace function source range is reversed"
        );
        ensure!(
            self.functions
                .iter()
                .all(|existing| existing.id != function.id),
            "Duplicate trace function ID `{}`",
            function.id
        );
        for node in &function.nodes {
            ensure!(
                function.source_range.start <= node.source_range.start
                    && node.source_range.start < node.source_range.end
                    && node.source_range.end <= function.source_range.end,
                "Node {} has a source range outside function `{}`",
                node.id.0,
                function.id
            );
            // Rust source can be reached through multiple analyzer paths (for
            // example, an imported module and its workspace index). Repeated
            // copies of the same source mapping are equivalent, so keep one
            // rather than making the whole trace build unusable.
        }
        let mut node_ranges = BTreeSet::new();
        function.nodes.retain(|node| {
            node_ranges.insert((node.source_range.start, node.source_range.end, node.id))
        });
        self.functions.push(function);
        Ok(())
    }

    pub fn node(&self, function: &str, id: NodeId) -> impl Iterator<Item = &TraceNode> {
        self.functions
            .iter()
            .find(|item| item.id == function)
            .into_iter()
            .flat_map(move |item| item.nodes.iter().filter(move |node| node.id == id))
    }
}

impl Default for TraceMap {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_receiver_identity_uses_normalized_paths_without_opening_files() -> Result<()> {
        let source = "struct Object { value: i32 }\nimpl Object { fn inspect(&self) -> i32 { self.value } }\n";
        let original = PathBuf::from("Alias/Source.rs");
        let recorded = PathBuf::from("Actual/source.rs");
        let sources = BTreeMap::from([(original.clone(), source.to_owned())]);
        let mut map = TraceMap::new();
        map.add_function(TraceFunction {
            id: "fixture::Object::inspect".into(),
            name: "inspect".into(),
            source_path: recorded.clone(),
            source_range: 0..source.len(),
            nodes: Vec::new(),
        })?;
        assert!(stable_debug_object_types(&sources, &map, Path::to_owned).is_empty());
        let normalized = stable_debug_object_types(&sources, &map, |path| {
            if path == original || path == recorded {
                PathBuf::from("canonical/source.rs")
            } else {
                path.to_owned()
            }
        });
        assert_eq!(normalized, BTreeSet::from(["Object".into()]));
        Ok(())
    }

    #[test]
    fn trace_instrumentation_keeps_tail_expressions_valid() -> Result<()> {
        use syn::spanned::Spanned;

        let source = "fn discount(amount: i32, percent: i32) -> i32 {\n    if amount >= 100 {\n        amount - amount * percent / 100\n    } else {\n        amount\n    }\n}\n";
        let parsed = syn::parse_file(source)?;
        let function = parsed
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Fn(function) if function.sig.ident == "discount" => Some(function),
                _ => None,
            })
            .context("fixture function was not parsed")?;
        let syn::Stmt::Expr(expression, None) = function
            .block
            .stmts
            .last()
            .context("fixture function has no tail expression")?
        else {
            anyhow::bail!("fixture function should return a tail expression");
        };
        let node_range = expression.span().byte_range();
        let mut map = TraceMap::new();
        map.add_function(TraceFunction {
            id: "fixture::discount".into(),
            name: "discount".into(),
            source_path: PathBuf::from("src/main.rs"),
            source_range: 0..source.len(),
            nodes: vec![TraceNode {
                id: NodeId(1),
                source_range: node_range,
            }],
        })?;

        let instrumented = instrument_code(source, &map, Path::to_owned)?;
        syn::parse_file(&instrumented)?;
        assert!(instrumented.contains("enter_node_guard"));
        Ok(())
    }

    #[test]
    fn trace_keeps_jumps_last_in_diverging_blocks() -> Result<()> {
        let source = "fn check(x: Option<i32>) -> i32 {
            loop {
                let Some(n) = x else { continue; };
                if n < 0 { break; }
                return n;
            }
            return 0;
        }";
        let mut map = TraceMap::new();
        let nodes = ["continue;", "break;", "return n;", "return 0;"]
            .into_iter()
            .enumerate()
            .map(|(i, text)| {
                let start = source.find(text).unwrap();
                TraceNode {
                    id: NodeId(i as u32 + 1),
                    source_range: start..start + text.len(),
                }
            })
            .collect();
        map.add_function(TraceFunction {
            id: "fixture::check".into(),
            name: "check".into(),
            source_path: PathBuf::from("src/main.rs"),
            source_range: 0..source.len(),
            nodes,
        })?;
        let result = instrument_code(source, &map, Path::to_owned)?;
        syn::parse_file(&result)?;
        for jump in ["continue;", "break;", "return n;", "return 0;"] {
            let (before, after) = result.split_once(jump).context("missing jump")?;
            assert!(before.contains("enter_node_guard"));
            assert!(after.trim_start().starts_with('}'), "{jump}");
        }
        Ok(())
    }

    #[test]
    fn external_snapshot_only_exposes_public_unconditional_scalars() -> Result<()> {
        let build = BuildId::fresh();
        let source = "pub struct Sample { pub count: i32, pub token: u32, hidden: i32, pub custom: Worker, #[cfg(test)] pub test: i32 }";
        let generated = external_snapshot_impl(build, "metrics", "Sample", source).context("schema")?;
        syn::parse_file(&generated)?;
        assert!(generated.contains("self.count") && generated.contains("[redacted]"));
        for name in ["self.hidden", "self.custom", "self.test", "self.token"] {
            assert!(!generated.contains(name));
        }
        for source in [
            "#[repr(packed)] pub struct Sample { pub count: i32 }",
            "pub struct Sample<T> { pub data: T }",
            "struct Sample { pub count: i32 }",
        ] {
            assert!(external_snapshot_impl(build, "metrics", "Sample", source).is_none());
        }
        Ok(())
    }

    #[test]
    fn trace_snapshot_checks_nested_types_before_generating_watches() -> Result<()> {
        for container in [
            "Arc",
            "Rc",
            "Cow",
            "VecDeque",
            "LinkedList",
            "BinaryHeap",
            "Range",
            "RangeInclusive",
        ] {
            for (inner, supported) in [("Option<i32>", true), ("Option<external::Unknown>", false)]
            {
                let ty = syn::parse_str(&format!("{container}<{inner}>"))?;
                assert_eq!(
                    supports_trace_snapshot_type(&ty, &Default::default()),
                    supported,
                    "{container}<{inner}>"
                );
            }
        }
        for arity in [0, 8, 12, 13] {
            let ty = syn::parse_str(&format!("({})", "u8,".repeat(arity)))?;
            assert_eq!(
                supports_trace_snapshot_type(&ty, &Default::default()),
                arity <= 12
            );
        }
        Ok(())
    }

    #[test]
    fn trace_watches_capture_local_custom_types_and_safe_compounds() -> Result<()> {
        use syn::spanned::Spanned;

        let source = "#[derive(Debug)] struct Local { value: i32 }\n#[derive(Debug)] struct Boxed<T> { payload: T }\nstruct Opaque;\nfn inspect() {\n    let nested: Option<Vec<(i32, bool)>> = Some(vec![(3, true)]);\n    let inferred = vec![5_i64, 8];\n    let custom: Local = Local { value: 9 };\n    let custom_nested: Option<Local> = Some(custom);\n    let generic: Boxed<i32> = Boxed { payload: 10 };\n    let opaque: Opaque = Opaque;\n}\n";
        let parsed = syn::parse_file(source)?;
        let function = parsed
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Fn(function) if function.sig.ident == "inspect" => Some(function),
                _ => None,
            })
            .context("fixture function was not parsed")?;
        let mut map = TraceMap::new();
        map.add_function(TraceFunction {
            id: "fixture::inspect".into(),
            name: "inspect".into(),
            source_path: PathBuf::from("src/main.rs"),
            source_range: function.span().byte_range(),
            nodes: Vec::new(),
        })?;

        let instrumented = instrument_code(source, &map, Path::to_owned)?;
        syn::parse_file(&instrumented)?;
        let trace_types = generated_trace_snapshot_types(&parsed);
        let generated = trace_snapshot_impls(&parsed, map.build_id, &trace_types);
        assert!(generated.contains("name: \"payload\""), "{generated}");
        assert!(
            generated.contains("trace_snapshot(&self.payload"),
            "{generated}"
        );
        assert_eq!(instrumented.matches("watch_typed(").count(), 5);
        assert_eq!(instrumented.matches("watch_debug(").count(), 1);
        assert!(instrumented.contains("\"custom\""));
        assert!(instrumented.contains("\"custom_nested\""));
        let generic_watch = instrumented
            .find("\"generic\"")
            .context("generic watch binding was not emitted")?;
        let generic_hook = instrumented[..generic_watch]
            .rfind("watch_")
            .context("generic watch hook was not emitted")?;
        assert!(
            instrumented[generic_hook..generic_watch].contains("watch_typed"),
            "generic values should use typed snapshots: {}",
            &instrumented[generic_hook..instrumented.len().min(generic_watch + 50)]
        );
        assert!(instrumented.contains("\"opaque\""));
        Ok(())
    }

    #[test]
    fn trace_maps_qualify_node_ranges_with_function_and_build_identity() -> Result<()> {
        let mut map = TraceMap::new();
        let id = map.build_id;
        map.add_function(TraceFunction {
            id: "demo::calculate".into(),
            name: "calculate".into(),
            source_path: PathBuf::from("src/lib.rs"),
            source_range: 10..80,
            nodes: vec![
                TraceNode {
                    id: NodeId(7),
                    source_range: 30..38,
                },
                TraceNode {
                    id: NodeId(7),
                    source_range: 45..53,
                },
            ],
        })?;

        assert_eq!(map.build_id, id);
        assert_eq!(map.node("demo::calculate", NodeId(7)).count(), 2);
        assert_eq!(map.node("other::calculate", NodeId(7)).count(), 0);

        let encoded = serde_json::to_vec(&map)?;
        let decoded: TraceMap = serde_json::from_slice(&encoded)?;
        assert_eq!(decoded, map);
        Ok(())
    }

    #[test]
    fn trace_maps_reject_duplicate_functions_and_ranges_outside_the_function() -> Result<()> {
        let function = TraceFunction {
            id: "demo::calculate".into(),
            name: "calculate".into(),
            source_path: PathBuf::from("src/lib.rs"),
            source_range: 10..80,
            nodes: vec![TraceNode {
                id: NodeId(7),
                source_range: 8..16,
            }],
        };
        let mut map = TraceMap::new();
        assert!(map.add_function(function.clone()).is_err());
        assert!(map.functions.is_empty());

        let mut valid = function;
        valid.nodes[0].source_range = 20..28;
        map.add_function(valid.clone())?;
        assert!(map.add_function(valid).is_err());
        Ok(())
    }

    #[test]
    fn fresh_trace_build_ids_are_distinct() {
        let ids = [BuildId::fresh(), BuildId::fresh(), BuildId::fresh()];
        assert_ne!(ids[0], ids[1]);
        assert_ne!(ids[1], ids[2]);
    }
}
