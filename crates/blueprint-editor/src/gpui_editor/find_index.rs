use super::{Document, Graph, Kind, NodeId, Path, PathBuf};
use crate::graph::{LocalBinding, Pin, RustAction};
use super::super::pin_display::PinView;
use std::sync::{Arc, mpsc};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Filter {
    All,
    Function,
    Type,
    Variable,
    Node,
    Pin,
    Note,
    Call,
}
impl Filter {
    pub(super) const OPTIONS: [Self; 8] = [
        Self::All,
        Self::Function,
        Self::Type,
        Self::Variable,
        Self::Node,
        Self::Pin,
        Self::Note,
        Self::Call,
    ];
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Function => "Function",
            Self::Type => "Type",
            Self::Variable => "Variable",
            Self::Node => "Node",
            Self::Pin => "Pin",
            Self::Note => "Note",
            Self::Call => "Call",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Node(NodeId),
    Frame(u64),
    Type(String),
    Function,
}
#[derive(Debug)]
pub(super) struct Location {
    pub path: Option<PathBuf>,
    pub function: Option<usize>,
    pub name: String,
    pub stamp: u64,
    pub caption: String,
}
impl Location {
    pub fn new(
        path: Option<&Path>,
        root: Option<&Path>,
        function: Option<usize>,
        name: String,
        stamp: u64,
    ) -> Arc<Self> {
        let mut caption = path
            .map(|p| {
                root.and_then(|r| p.strip_prefix(r).ok())
                    .unwrap_or(p)
                    .display()
                    .to_string()
            })
            .unwrap_or_else(|| "Current graph".into());
        if !name.is_empty() {
            caption.push_str("  /  ");
            caption.push_str(&name);
        }
        Arc::new(Self {
            path: path.map(Path::to_owned),
            function,
            name,
            stamp,
            caption,
        })
    }
}
#[derive(Clone, Debug)]
pub(super) struct Hit {
    pub kind: Filter,
    pub label: String,
    pub target: Target,
    pub location: Arc<Location>,
    key: String,
}
impl Hit {
    fn new(location: &Arc<Location>, kind: Filter, target: Target, label: String) -> Self {
        let key = label.to_lowercase();
        Self {
            kind,
            label: label.split_whitespace().collect::<Vec<_>>().join(" "),
            target,
            location: location.clone(),
            key,
        }
    }
}

pub(super) fn graph_hits(g: &Graph, loc: Arc<Location>) -> Vec<Hit> {
    let inferred = g.inferred_pins().unwrap_or_default();
    let incoming = std::cell::OnceCell::<std::collections::BTreeMap<Pin, Pin>>::new();
    graph_hits_with(g, loc, |pin, output| {
        let describe = |p: Pin, output| {
            PinView::new(g.nodes.get(&p.node)?, p.slot, output, inferred.label(p, output))
        };
        let view = describe(pin, output)?;
        let view = if !output && view.type_text() == "?"
            && let Some(&source) = incoming.get_or_init(|| {
                g.links.iter().map(|link| (link.to, link.from)).collect()
            }).get(&pin)
            && let Some(ty) = describe(source, true).and_then(|v| v.data_type().map(str::to_owned))
        {
            let name = view.name;
            return Some((format!("{name}: {ty}"), Some(ty)));
        } else {
            view
        };
        Some((view.compact(), view.data_type().map(str::to_owned)))
    })
}

pub(super) fn graph_hits_with(
    g: &Graph,
    loc: Arc<Location>,
    mut describe_pin: impl FnMut(Pin, bool) -> Option<(String, Option<String>)>,
) -> Vec<Hit> {
    let mut hits = Vec::new();
    if !loc.name.is_empty() {
        hits.push(Hit::new(
            &loc,
            Filter::Function,
            Target::Function,
            loc.name.clone(),
        ));
    }
    for (&id, n) in &g.nodes {
        let name = n.display_name();
        let mut add = |kind, label: String| {
            hits.push(Hit::new(
                &loc,
                kind,
                Target::Node(id),
                format!("{label}  ·  #{}", id.0),
            ))
        };
        let mut text = name.to_string();
        if !n.value.is_empty() && n.value != name {
            text.push_str("  ·  ");
            text.push_str(&n.value);
        }
        add(Filter::Node, text);
        if let Some(note) = g.notes.get(&id) {
            add(Filter::Note, note.clone());
        }
        if n.kind == Kind::RustAction(RustAction::Comment) {
            add(Filter::Note, n.value.clone());
        }
        if n.syntax
            .as_ref()
            .is_some_and(|s| s.title.starts_with("Get · ") || s.title.starts_with("Set · "))
        {
            add(Filter::Variable, name.to_string());
        }
        let mut types = std::collections::BTreeSet::new();
        if !n.struct_type.is_empty() {
            types.insert(n.struct_type.clone());
        }
        if let Some(binding) = &n.local_binding {
            add(
                Filter::Variable,
                match binding {
                    LocalBinding::Named {
                        name, rust_type, ..
                    } => format!("{name}  {rust_type}"),
                    LocalBinding::Pattern(pattern) => pattern.clone(),
                },
            );
        }
        for arg in &n.entry_inputs {
            types.insert(arg.rust_type.clone());
            add(Filter::Variable, format!("{}  {}", arg.name, arg.rust_type));
        }
        if let Kind::Loop(crate::graph::LoopKind::For, _) = n.kind {
            add(Filter::Variable, n.value.clone());
        }
        for arm in &n.match_arms {
            if arm.pattern.contains('(') || arm.pattern.contains('{') {
                add(Filter::Variable, arm.pattern.clone());
            }
        }
        if let Some(f) = &n.function {
            add(Filter::Call, f.path.clone());
        } else if matches!(
            n.kind,
            Kind::RustInvoke
                | Kind::RustFunctionResult
                | Kind::RustCallExec
                | Kind::Println
                | Kind::Print
        ) || n
            .syntax
            .as_ref()
            .is_some_and(|s| s.title.starts_with("Macro · "))
        {
            add(Filter::Call, name.to_string());
        }
        for out in [false, true] {
            for slot in 0..n.pin_count(out) {
                let Some((label, ty)) = describe_pin(Pin { node: id, slot }, out) else {
                    continue;
                };
                let dir = if out { "Out" } else { "In" };
                if let Some(ty) = ty {
                    types.insert(ty);
                }
                let value = if out {
                    ""
                } else {
                    n.default_at(slot).unwrap_or("")
                };
                add(
                    Filter::Pin,
                    format!("{label}  {value}  ·  {dir} {slot}  ·  {name}"),
                );
            }
        }
        for ty in types {
            if !ty.is_empty() {
                add(Filter::Type, format!("{ty}  ·  {name}"));
            }
        }
    }
    for frame in &g.frames {
        hits.push(Hit::new(
            &loc,
            Filter::Note,
            Target::Frame(frame.key),
            format!("{}  {}", frame.title, frame.note),
        ));
    }
    hits
}

pub(super) fn matches(hits: &[Hit], filter: Filter, query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    let terms = query.split_whitespace().collect::<Vec<_>>();
    let mut result = Vec::new();
    let mut context = String::new();
    let mut last = None;
    for (i, h) in hits.iter().enumerate() {
        if filter != Filter::All && h.kind != filter {
            continue;
        }
        if last != Some(Arc::as_ptr(&h.location)) {
            context = h.location.caption.to_lowercase();
            last = Some(Arc::as_ptr(&h.location));
        }
        if terms.is_empty()
            || (terms.iter().any(|t| h.key.contains(t))
                && terms
                    .iter()
                    .all(|t| h.key.contains(t) || context.contains(t)))
        {
            let rank = if h.key.starts_with(&query) {
                0
            } else if h.key.contains(&query) {
                1
            } else {
                2
            };
            let priority = match h.kind {
                Filter::Node => 1,
                Filter::Pin => 2,
                _ => 0,
            };
            result.push(((rank, priority), i));
        }
    }
    result.sort_by_key(|r| r.0);
    result.into_iter().map(|(_, i)| i).collect()
}

pub(super) struct Batch {
    pub version: u64,
    pub hits: Vec<Hit>,
    pub errors: Vec<String>,
}
fn read_file(
    store: &dyn blueprint_application::ports::DocumentStore,
    path: &Path,
    root: Option<&Path>,
    active: Option<&(PathBuf, usize, u64)>,
    version: u64,
) -> anyhow::Result<Batch> {
    let path = store.canonicalize(path)?;
    anyhow::ensure!(
        root.is_none_or(|r| path.starts_with(r)),
        "Outside workspace"
    );
    let doc = Document::for_search_with(store, &path)?;
    let stamp = doc.search_stamp();
    let current = active.filter(|(p, _, _)| *p == path);
    anyhow::ensure!(
        current.is_none_or(|(_, _, s)| *s == stamp),
        "Open document has changed on disk"
    );
    let mut batch = Batch {
        version,
        hits: Vec::new(),
        errors: Vec::new(),
    };
    if let Some(reason) = doc.read_only_reason() {
        batch.errors.push(format!("{} · {reason}", path.display()));
    }
    let loc = Location::new(Some(&path), root, None, String::new(), stamp);
    for ty in &doc.functions.types {
        batch.hits.push(Hit::new(
            &loc,
            Filter::Type,
            Target::Type(ty.name.clone()),
            ty.name.clone(),
        ));
    }
    for (i, f) in doc.functions.items.iter().enumerate() {
        if current.is_some_and(|(_, skip, _)| *skip == i) {
            continue;
        }
        let loc = Location::new(Some(&path), root, Some(i), f.name.clone(), stamp);
        if !f.has_body() {
            batch.hits.push(Hit::new(
                &loc,
                Filter::Function,
                Target::Function,
                f.name.clone(),
            ));
            continue;
        }
        match doc.select_graph(i) {
            Ok(g) => batch.hits.extend(graph_hits(&g, loc)),
            Err(err) => batch.errors.push(format!("{} · {err}", loc.caption)),
        }
    }
    Ok(batch)
}

pub(super) fn build(
    store: &'static dyn blueprint_application::ports::DocumentStore,
    paths: Vec<PathBuf>,
    root: Option<PathBuf>,
    active: Option<(PathBuf, usize, u64)>,
    version: u64,
) -> mpsc::Receiver<Batch> {
    let (tx, rx) = mpsc::sync_channel(4);
    std::thread::spawn(move || {
        for path in paths {
            let batch =
                read_file(store, &path, root.as_deref(), active.as_ref(), version).unwrap_or_else(|err| {
                    Batch {
                        version,
                        hits: Vec::new(),
                        errors: vec![format!("{} · {err}", path.display())],
                    }
                });
            if tx.send(batch).is_err() {
                return;
            }
        }
    });
    rx
}
