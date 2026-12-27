use std::path::{Path, PathBuf};
#[cfg(any(test, feature = "test-support"))]
use std::{fs, io::Write};

use super::history::FileEdit;
use anyhow::{Context, Result, ensure};
pub use persistence::PreparedRender;
use serde::{Deserialize, Serialize};

use crate::{
    compiler::NodeSpans,
    graph::{Graph, NodeId},
    project::reverse::Functions,
};

/// Monotonic revision counter for the in-memory document state. Every write
/// path (`save_source`, `save_view`, `save_type_parameters`) bumps it so
/// background tasks (analysis, rename) can prove they analyzed the exact
/// revision they started with, and results can be rejected when the document
/// moved on. The counter is never persisted — reopening a document starts a
/// fresh sequence, which is fine because staleness only matters within one
/// editing session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Revision(u64);

impl Revision {
    pub fn next(&self) -> Revision {
        Revision(self.0 + 1)
    }
    pub fn is_stale_against(&self, other: Revision) -> bool {
        *self < other
    }
    /// The raw counter value, for handing to the analyzer's revision-tagged API.
    pub fn value(&self) -> u64 {
        self.0
    }
}

pub struct Document {
    pub path: PathBuf,
    pub source: String,
    pub functions: Functions,
    pub identity: PathBuf,
    sidecar: SavedFile,
    sidecar_bytes: Option<Vec<u8>>,
    read_only: Option<String>,
    wiring_issue: bool,
    conflict: std::cell::Cell<bool>,
    revision: Revision,
}

#[derive(Clone, Deserialize, Serialize)]
struct SavedFile {
    version: u32,
    #[serde(default)]
    last_function: u64,
    views: Vec<SavedFunction>,
}

#[derive(Clone, Deserialize, Serialize)]
struct SavedFunction {
    #[serde(default)]
    function_key: ports::FunctionKey,
    #[serde(default)]
    ports: ports::Ports,
    name: String,
    occurrence: usize,
    source: String,
    active: bool,
    graph: Graph,
    canvas: SavedCanvas,
    spans: NodeSpans,
}

#[derive(Clone, Deserialize, Serialize)]
struct SavedCanvas {
    pan: [f32; 2],
    zoom: f32,
    selection: Vec<NodeId>,
    focus_entry: bool,
}

fn sidecar_path(source: &Path) -> PathBuf {
    let mut name = source.file_name().unwrap_or_default().to_os_string();
    name.push(".json");
    source.with_file_name(".rust-blueprint").join(name)
}

fn read_optional_with(store: &dyn crate::ports::DocumentStore, path: &Path) -> Result<Option<Vec<u8>>> {
    match store.read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[cfg(any(test, feature = "test-support"))]
fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

impl Document {
    pub fn template_use_graphs(&self) -> impl Iterator<Item = (&str, usize, &Graph)> {
        self.sidecar
            .views
            .iter()
            .map(|view| (view.name.as_str(), view.occurrence, &view.graph))
    }

    pub fn snapshot(&self) -> (String, Option<Vec<u8>>) {
        (self.source.clone(), self.sidecar_bytes.clone())
    }

    pub fn edits_since(
        &self,
        (source, layout): (String, Option<Vec<u8>>),
    ) -> Result<Vec<FileEdit>> {
        let mut edits = Vec::new();
        if source != self.source {
            edits.push(FileEdit {
                path: self.identity.clone(),
                before: Some(source),
                after: self.source.clone(),
            });
        }
        if layout != self.sidecar_bytes
            && let Some(bytes) = &self.sidecar_bytes
        {
            edits.push(FileEdit {
                path: sidecar_path(&self.identity),
                before: layout.map(String::from_utf8).transpose()?,
                after: std::str::from_utf8(bytes)?.to_owned(),
            });
        }
        Ok(edits)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn open(path: &Path) -> Result<Self> {
        Self::read_document(path, true)
    }

    pub fn open_with(store: &dyn crate::ports::DocumentStore, path: &Path) -> Result<Self> {
        Self::read_document_with(store, path, true)
    }

    pub fn for_search_with(store: &dyn crate::ports::DocumentStore, path: &Path) -> Result<Self> {
        Self::read_document_with(store, path, false)
    }

    fn read_document_with(store: &dyn crate::ports::DocumentStore, path: &Path, recover: bool) -> Result<Self> {
        Self::check_path(path)?;
        let identity = store.canonicalize(path)?;
        let read_only = if recover {
            store.recover_document(&identity, persistence::validate_pending_layout)
                .err().map(|error| format!("Unfinished save. {error:#}"))
        } else {
            ensure!(read_optional_with(store, &persistence::pending_path(&identity))?.is_none(), "Pending save");
            None
        };
        let source = String::from_utf8(store.read(&identity)?)?;
        let layout = read_optional_with(store, &sidecar_path(&identity))?;
        Self::hydrate(path, identity, source, layout, read_only)
    }

    /// Indexing must never recover a pending save or write a sidecar.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_search(path: &Path) -> Result<Self> {
        Self::read_document(path, false)
    }

    pub fn search_stamp(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        self.source.hash(&mut hasher);
        self.sidecar_bytes.hash(&mut hasher);
        hasher.finish()
    }

    fn check_path(path: &Path) -> Result<()> {
        ensure!(
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("rs")),
            "Choose a .rs file"
        );
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    fn read_document(path: &Path, recover: bool) -> Result<Self> {
        Self::check_path(path)?;
        let identity = fs::canonicalize(path)?;
        let read_only = if recover {
            persistence::recover(&identity)
                .err()
                .map(|error| format!("Unfinished save. {error:#}"))
        } else {
            ensure!(
                !persistence::pending_path(&identity).try_exists()?,
                "Pending save"
            );
            None
        };
        let source = fs::read_to_string(&identity)?;
        let sidecar_bytes = read_optional(&sidecar_path(&identity))?;
        Self::hydrate(path, identity, source, sidecar_bytes, read_only)
    }

    fn hydrate(path: &Path, identity: PathBuf, source: String, sidecar_bytes: Option<Vec<u8>>, mut read_only: Option<String>) -> Result<Self> {
        let functions = Functions::parse(&source)?;
        let mut sidecar = SavedFile {
            version: ports::FORMAT,
            last_function: 0,
            views: Vec::new(),
        };
        let mut wiring_issue = false;
        if read_only.is_none()
            && let Some(bytes) = &sidecar_bytes
        {
            // A newer schema may have completely different view and graph types.
            #[derive(Deserialize)]
            struct Header {
                version: u64,
            }
            let header: Header = serde_json::from_slice(bytes)
                .context("Invalid graph sidecar; preserve it before reopening")?;
            if header.version > u64::from(ports::FORMAT) {
                read_only = Some(format!(
                    "Graph format v{} requires a newer editor",
                    header.version
                ));
            } else {
                ensure!(header.version > 0, "Unsupported graph sidecar version");
                sidecar = serde_json::from_slice(bytes).context("Invalid graph sidecar")?;
                if let Err(error) = sidecar
                    .resolve_ports()
                    .and_then(|()| sidecar.reconcile_source(&source, &functions))
                {
                    // Never show a partially migrated graph or overwrite its raw JSON.
                    sidecar.views.clear();
                    wiring_issue = true;
                    read_only = Some(format!("Graph wiring needs review. {error:#}"));
                }
            }
        }
        Ok(Self {
            path: path.to_owned(),
            source,
            functions,
            identity,
            sidecar,
            sidecar_bytes,
            read_only,
            wiring_issue,
            conflict: std::cell::Cell::new(false),
            revision: Revision::default(),
        })
    }

    /// The revision of the in-memory state. Analysis and rename snapshots are
    /// tagged with this so stale results can be detected and discarded.
    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn read_only_reason(&self) -> Option<&str> {
        self.read_only.as_deref()
    }

    pub fn has_wiring_issue(&self) -> bool {
        self.wiring_issue
    }

    pub fn wiring_report(&self) -> Result<String> {
        use std::fmt::Write as _;
        ensure!(self.wiring_issue, "No unresolved graph wiring");
        let original: SavedFile = serde_json::from_slice(
            self.sidecar_bytes
                .as_deref()
                .context("Missing original graph")?,
        )?;
        let mut report = format!(
            "{}\n{}\n",
            sidecar_path(&self.identity).display(),
            self.read_only_reason().unwrap_or_default()
        );
        for view in original.views {
            writeln!(
                report,
                "\n{} #{} · saved wiring v{}",
                view.name,
                view.occurrence + 1,
                original.version
            )?;
            for (&id, node) in &view.graph.nodes {
                for (i, input) in node.entry_inputs.iter().enumerate() {
                    writeln!(report, "  {}.{} output {}", id.0, i + 1, input.name)?;
                }
                if let Some(call) = &node.function {
                    for (i, arg) in call.parameters.iter().enumerate() {
                        writeln!(
                            report,
                            "  {}.{} input {}",
                            id.0,
                            node.kind.inputs().len() + i,
                            arg.name
                        )?;
                    }
                }
            }
            for (i, link) in view.graph.links.iter().enumerate() {
                writeln!(
                    report,
                    "  wire {i} · {}.{} → {}.{}",
                    link.from.node.0, link.from.slot, link.to.node.0, link.to.slot
                )?;
            }
        }
        Ok(report)
    }

    pub fn ensure_writable(&self) -> Result<()> {
        if let Some(reason) = &self.read_only {
            anyhow::bail!("Read only. {reason}");
        }
        Ok(())
    }

    /// Replaces the document's source text, bumping the revision so background
    /// tasks know their snapshot is out of date.
    pub fn set_source(&mut self, source: &str) -> Result<()> {
        self.source = source.to_owned();
        self.functions = Functions::parse(source)?;
        self.revision = self.revision.next();
        Ok(())
    }

    fn occurrence(&self, index: usize) -> Result<usize> {
        let function = self
            .functions
            .items
            .get(index)
            .context("Missing Rust function")?;
        Ok(self
            .functions
            .items
            .iter()
            .take(index)
            .filter(|f| f.name == function.name)
            .count())
    }

    pub fn select_graph(&self, index: usize) -> Result<Graph> {
        self.stored_graph(index).map(|(graph, _)| graph)
    }

    fn stored_graph(&self, index: usize) -> Result<(Graph, NodeSpans)> {
        let occurrence = self.occurrence(index)?;
        let function = &self.functions.items[index];
        if let Some(view) = self.sidecar.views.iter().find(|view| {
            view.name == function.name
                && view.occurrence == occurrence
                && self.source.get(function.item_range.clone()) == Some(view.source.as_str())
        }) {
            view.graph.validate_saved()?;
            return Ok((view.graph.clone(), view.spans.clone()));
        }
        function.graph_with_spans(&self.source)
    }

    pub fn pending_http_output(&self, index: usize, graph: &Graph) -> Option<&'static str> {
        let ty = graph.http_return_type()?;
        let function = self.functions.items.get(index)?;
        (function.settings(&self.source).ok()?.output != ty).then_some(ty)
    }

    pub fn preview(&self, index: usize, graph: &Graph) -> Result<String> {
        self.render_function(index, graph).map(|(source, _)| source)
    }

    // Spans stay body-relative in the sidecar, including when only the signature changes.
    pub fn render_function(
        &self,
        index: usize,
        graph: &Graph,
    ) -> Result<(String, NodeSpans)> {
        let function = self
            .functions
            .items
            .get(index)
            .context("Missing Rust function")?;
        if graph.user_event.is_some() {
            Self::validate_user_event(function, &self.source)?;
        }
        let (mut baseline, stored_spans) = self.stored_graph(index)?;
        baseline.routes.clone_from(&graph.routes);
        baseline.folds.clone_from(&graph.folds);
        baseline.frames.clone_from(&graph.frames);
        baseline.bookmarks.clone_from(&graph.bookmarks);
        baseline.notes.clone_from(&graph.notes);
        // Moving a card must not rewrite comments or formatting in its Rust body.
        for (id, node) in &mut baseline.nodes {
            if let Some(edited) = graph.nodes.get(id) {
                node.position = edited.position;
                // The analyzer proved this constructor identity; its visual
                // upgrade preserves the exact expression and existing spans.
                if node.empty_string_card_source().is_none()
                    && let Some(text) = edited.empty_string_card_source()
                    && node.string_new_source() == Some(text)
                    && !graph.links.iter().any(|l| l.to.node == *id)
                {
                    node.use_empty_string(text.to_owned());
                }
            }
        }
        let (mut source, spans) = if baseline == *graph {
            // An explicit save may clean up older generated operator wrappers
            // in just this function, never rewrite imported or unrelated code.
            let text = &self.source[function.item_range.clone()];
            let may_have_old_wrappers = ["= (", "return (", "while (", "if (", "break ("]
                .iter()
                .any(|prefix| text.contains(prefix));
            let migration = (may_have_old_wrappers && stored_spans.entries().next().is_some())
                .then(|| function.replace_body_with_spans(&self.source, graph).ok())
                .flatten()
                .filter(|(new, _)| generated_parens_only(&self.source, new));
            migration.unwrap_or_else(|| (self.source.clone(), stored_spans))
        } else {
            function.replace_body_with_spans(&self.source, graph)?
        };
        if let Some(ty) = self.pending_http_output(index, graph) {
            let original = function.settings(&self.source)?;
            let edited = crate::project::reverse::FunctionSettings {
                output: ty.into(),
                ..original.clone()
            };
            source = function.replace_settings(source, (&original, &edited))?;
        }
        let updated_functions = Functions::parse(&source)?;
        let updated_function = updated_functions
            .items
            .get(index)
            .context("Missing Rust function after graph update")?;
        Self::validate_await_context(&source, updated_function)?;
        Ok((source, spans))
    }

    fn validate_await_context(
        source: &str,
        function: &crate::project::reverse::Function,
    ) -> Result<()> {
        use syn::visit::{self, Visit};

        struct AwaitContext {
            asynchronous: bool,
            invalid: bool,
        }
        impl<'ast> Visit<'ast> for AwaitContext {
            fn visit_expr_await(&mut self, node: &'ast syn::ExprAwait) {
                self.invalid |= !self.asynchronous;
                visit::visit_expr_await(self, node);
            }

            fn visit_expr_async(&mut self, node: &'ast syn::ExprAsync) {
                let previous = self.asynchronous;
                self.asynchronous = true;
                visit::visit_expr_async(self, node);
                self.asynchronous = previous;
            }

            fn visit_expr_closure(&mut self, node: &'ast syn::ExprClosure) {
                let previous = self.asynchronous;
                self.asynchronous = node.asyncness.is_some();
                visit::visit_expr_closure(self, node);
                self.asynchronous = previous;
            }

            fn visit_expr_const(&mut self, node: &'ast syn::ExprConst) {
                let previous = self.asynchronous;
                self.asynchronous = false;
                visit::visit_expr_const(self, node);
                self.asynchronous = previous;
            }

            fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
                let previous = self.asynchronous;
                self.asynchronous = node.sig.asyncness.is_some();
                visit::visit_item_fn(self, node);
                self.asynchronous = previous;
            }

            fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
                let previous = self.asynchronous;
                self.asynchronous = node.sig.asyncness.is_some();
                visit::visit_impl_item_fn(self, node);
                self.asynchronous = previous;
            }

            fn visit_trait_item_fn(&mut self, node: &'ast syn::TraitItemFn) {
                let previous = self.asynchronous;
                self.asynchronous = node.sig.asyncness.is_some();
                visit::visit_trait_item_fn(self, node);
                self.asynchronous = previous;
            }

            fn visit_item_const(&mut self, node: &'ast syn::ItemConst) {
                let previous = self.asynchronous;
                self.asynchronous = false;
                visit::visit_item_const(self, node);
                self.asynchronous = previous;
            }

            fn visit_item_static(&mut self, node: &'ast syn::ItemStatic) {
                let previous = self.asynchronous;
                self.asynchronous = false;
                visit::visit_item_static(self, node);
                self.asynchronous = previous;
            }

            fn visit_impl_item_const(&mut self, node: &'ast syn::ImplItemConst) {
                let previous = self.asynchronous;
                self.asynchronous = false;
                visit::visit_impl_item_const(self, node);
                self.asynchronous = previous;
            }

            fn visit_trait_item_const(&mut self, node: &'ast syn::TraitItemConst) {
                let previous = self.asynchronous;
                self.asynchronous = false;
                visit::visit_trait_item_const(self, node);
                self.asynchronous = previous;
            }
        }

        let item = syn::parse_str::<syn::ItemFn>(
            source
                .get(function.item_range.clone())
                .context("Invalid function source range")?,
        )
        .context("Could not parse updated function")?;
        let mut context = AwaitContext {
            asynchronous: item.sig.asyncness.is_some(),
            invalid: false,
        };
        context.visit_block(&item.block);
        ensure!(
            !context.invalid,
            "`.await` is only valid inside an async function, async block, or async closure"
        );
        Ok(())
    }

    pub fn validate_user_event(
        function: &crate::project::reverse::Function,
        source: &str,
    ) -> Result<()> {
        ensure!(
            function.owner.is_none(),
            "User events must be free Rust functions"
        );
        let item = syn::parse_str::<syn::ItemFn>(
            source
                .get(function.item_range.clone())
                .context("Invalid user event source range")?,
        )
        .context("Could not parse user event function")?;
        ensure!(
            item.sig.asyncness.is_none()
                && item.sig.constness.is_none()
                && item.sig.unsafety.is_none()
                && item.sig.generics.params.is_empty()
                && item.sig.variadic.is_none(),
            "User events must be safe, synchronous, non-generic functions without variadic parameters"
        );
        ensure!(
            matches!(&item.sig.output, syn::ReturnType::Default)
                || matches!(&item.sig.output, syn::ReturnType::Type(_, ty) if matches!(ty.as_ref(), syn::Type::Tuple(tuple) if tuple.elems.is_empty())),
            "User event functions must return ()"
        );
        struct PayloadTypes(bool);
        impl<'ast> syn::visit::Visit<'ast> for PayloadTypes {
            fn visit_type_reference(&mut self, node: &'ast syn::TypeReference) {
                self.0 |= node.mutability.is_some()
                    || node
                        .lifetime
                        .as_ref()
                        .is_none_or(|lifetime| lifetime.ident != "static");
                syn::visit::visit_type_reference(self, node);
            }

            fn visit_lifetime(&mut self, lifetime: &'ast syn::Lifetime) {
                self.0 |= lifetime.ident != "static";
            }

            fn visit_type_impl_trait(&mut self, _: &'ast syn::TypeImplTrait) {
                self.0 = true;
            }
        }
        let mut payload_types = PayloadTypes(false);
        for input in item.sig.inputs {
            let syn::FnArg::Typed(input) = input else {
                anyhow::bail!("User event functions cannot take self")
            };
            ensure!(
                matches!(
                    &*input.pat,
                    syn::Pat::Ident(pattern)
                        if pattern.by_ref.is_none()
                            && pattern.mutability.is_none()
                            && pattern.subpat.is_none()
                            && pattern.attrs.is_empty()
                ),
                "User event parameters must use simple immutable names"
            );
            syn::visit::Visit::visit_type(&mut payload_types, &input.ty);
        }
        ensure!(
            !payload_types.0,
            "User event parameters must be owned or use only 'static shared references"
        );
        Ok(())
    }

    pub fn select_camera(&self, index: usize) -> Option<([f32; 2], f32, Option<NodeId>)> {
        let occurrence = self.occurrence(index).ok()?;
        let function = self.functions.items.get(index)?;
        let view = self.sidecar.views.iter().find(|v| {
            v.name == function.name
                && v.occurrence == occurrence
                && self.source.get(function.item_range.clone()) == Some(v.source.as_str())
        })?;
        if view.canvas.focus_entry {
            return None;
        }
        Some((
            view.canvas.pan,
            view.canvas.zoom,
            view.canvas.selection.first().copied(),
        ))
    }

    pub fn source_spans(&self, index: usize, graph: &Graph) -> Result<NodeSpans> {
        self.live_snapshot(index, graph).map(|(_, spans)| spans)
    }

    pub fn live_snapshot(&self, index: usize, graph: &Graph) -> Result<(String, NodeSpans)> {
        let function = self
            .functions
            .items
            .get(index)
            .context("Missing function")?;
        let (source, mut spans) = self.render_function(index, graph)?;
        let body = if self.pending_http_output(index, graph).is_some() {
            Functions::parse(&source)?.items[index].body_range()
        } else {
            function.body_range()
        };
        if let Some(body) = body {
            spans.shift(body.start);
        }
        Ok((source, spans))
    }

    pub fn save_source_with(&mut self, store: &dyn crate::ports::DocumentStore, source: &str) -> Result<()> {
        let functions = Functions::parse(source)?;
        self.check_snapshot_with(store)?;
        let edit = FileEdit { path: self.identity.clone(), before: Some(self.source.clone()), after: source.to_owned() };
        store.check(&edit, true)?;
        store.write(&edit, true)?;
        self.source = edit.after;
        self.functions = functions;
        self.revision = self.revision.next();
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn save_source(&mut self, source: &str) -> Result<()> {
        let functions = Functions::parse(source)?;
        self.check_snapshot()?;
        let file = persistence::stage(&self.identity, source.as_bytes())?;
        file.as_file()
            .set_permissions(fs::metadata(&self.identity)?.permissions())?;
        self.check_snapshot()?;
        file.persist(&self.identity)?;
        self.source = source.to_owned();
        self.functions = functions;
        self.revision = self.revision.next();
        Ok(())
    }

    pub fn save_type_parameters(&mut self, store:&dyn crate::ports::DocumentStore, source: &str) -> Result<()> {
        self.check_snapshot_with(store)?;
        super::files::commit(
            store,
            vec![(
                self.identity.clone(),
                self.source.clone(),
                source.to_owned(),
            )],
            Vec::new(),
        )?;
        *self = Self::open_with(store, &self.path)?;
        Ok(())
    }

    pub fn has_conflict(&self) -> bool {
        self.conflict.get()
    }

    pub fn check_snapshot_with(&self, store: &dyn crate::ports::DocumentStore) -> Result<()> {
        self.ensure_writable()?;
        let optional = |path: &Path| match store.read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        };
        ensure!(
            optional(&persistence::pending_path(&self.identity))?.is_none(),
            "Unfinished save. Reopen the file before saving."
        );
        self.conflict.set(true);
        ensure!(
            optional(&sidecar_path(&self.identity))? == self.sidecar_bytes,
            "Graph layout changed on disk. Reopen the file before saving."
        );
        ensure!(
            store.canonicalize(&self.path)? == self.identity
                && store.read(&self.identity)? == self.source.as_bytes(),
            "{} changed on disk. Reopen it before saving.", self.path.display()
        );
        self.conflict.set(false);
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn check_snapshot(&self) -> Result<()> {
        self.ensure_writable()?;
        ensure!(
            !persistence::pending_path(&self.identity).try_exists()?,
            "Unfinished save. Reopen the file before saving."
        );
        self.check_pair()
    }

    #[cfg(any(test, feature = "test-support"))]
    fn check_pair(&self) -> Result<()> {
        self.conflict.set(true);
        ensure!(
            read_optional(&sidecar_path(&self.identity))? == self.sidecar_bytes,
            "Graph layout changed on disk. Reopen the file before saving."
        );
        ensure!(
            fs::canonicalize(&self.path)? == self.identity
                && fs::read_to_string(&self.identity)? == self.source,
            "{} changed on disk. Reopen it before saving.",
            self.path.display()
        );
        self.conflict.set(false);
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn save_graph(&mut self, index: usize, graph: &Graph) -> Result<()> {
        let camera = self.select_camera(index).unwrap_or(([0.0; 2], 1.0, None));
        self.save_view(index, graph, camera)
    }
}
#[path = "document_conflict.rs"]
mod conflict;
fn generated_parens_only(before: &str, after: &str) -> bool {
    use quote::ToTokens;
    use syn::visit_mut::{self, VisitMut};

    if before.len() <= after.len() {
        return false;
    }

    // Compare exact token bytes including comments, whitespace, and literals.
    // Only individual punctuation tokens can be deleted.
    fn tokens(source: &str) -> impl Iterator<Item = (rustc_lexer::TokenKind, &str)> {
        rustc_lexer::tokenize(source).scan(0usize, move |offset, token| {
            let start = *offset;
            *offset += token.len;
            Some((token.kind, &source[start..*offset]))
        })
    }
    let mut target = tokens(after).peekable();
    let (mut opened, mut closed) = (0, 0);
    for token in tokens(before) {
        if target.peek() == Some(&token) {
            target.next();
        } else {
            match token.0 {
                rustc_lexer::TokenKind::OpenParen => opened += 1,
                rustc_lexer::TokenKind::CloseParen => closed += 1,
                _ => return false,
            }
        }
    }
    if opened == 0 || opened != closed || target.next().is_some() {
        return false;
    }

    // Ignore transparent expression parentheses only when the *parsed tree*
    // stays identical. Dropping a required grouping changes that tree.
    struct IgnoreParens;
    impl VisitMut for IgnoreParens {
        fn visit_expr_mut(&mut self, expr: &mut syn::Expr) {
            while matches!(expr, syn::Expr::Paren(paren) if paren.attrs.is_empty()) {
                let parent = std::mem::replace(expr, syn::Expr::Verbatim(Default::default()));
                if let syn::Expr::Paren(parent) = parent {
                    *expr = *parent.expr;
                }
            }
            visit_mut::visit_expr_mut(self, expr);
        }
    }
    let (Ok(mut before), Ok(mut after)) = (syn::parse_file(before), syn::parse_file(after)) else {
        return false;
    };
    IgnoreParens.visit_file_mut(&mut before);
    IgnoreParens.visit_file_mut(&mut after);
    before.into_token_stream().to_string() == after.into_token_stream().to_string()
}

#[path = "document_persistence.rs"]
mod persistence;
#[path = "document_ports.rs"]
mod ports;
#[path = "document_rename.rs"]
mod rename;

#[cfg(test)]
#[path = "document_tests.rs"]
mod tests;
