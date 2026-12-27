use std::path::Path;

use anyhow::{Context, Result, ensure};

use crate::{
    Document,
    graph::Graph,
    ports::{DocumentStore, PublishModule},
    project::{plan_function_source, rust_modules},
};

fn module_declaration(
    store: &dyn DocumentStore,
    parent: &Document,
    child: &Path,
) -> Result<Option<String>> {
    let identity = store.canonicalize(&parent.path)?;
    let directory = identity.parent().context("Missing source directory")?;
    let child_directory =
        store.canonicalize(child.parent().context("Missing module directory")?)?;
    ensure!(
        child_directory.starts_with(directory),
        "Choose a module inside the parent source directory"
    );
    let root = identity
        .file_name()
        .is_some_and(|name| name == "main.rs" || name == "lib.rs");
    rust_modules::declaration(store, &identity, root, child, &parent.source)
}

pub fn connect_module(
    store: &dyn DocumentStore,
    parent: &mut Document,
    child: &Path,
) -> Result<()> {
    let child = store.canonicalize(child)?;
    ensure!(
        child.extension().is_some_and(|ext| ext == "rs"),
        "Choose a Rust module"
    );
    syn::parse_file(&String::from_utf8(store.read(&child)?)?)?;
    if let Some(declaration) = module_declaration(store, parent, &child)? {
        parent.save_source_with(store, &format!("{}{declaration}", parent.source))?;
    }
    Ok(())
}

pub fn create_module(
    store: &dyn DocumentStore,
    parent: &mut Document,
    path: &Path,
    http_handler: Option<bool>,
) -> Result<Document> {
    let directory = store.canonicalize(path.parent().context("Missing module directory")?)?;
    let filename = path.file_name().context("Missing module name")?;
    let path = directory.join(filename);
    ensure!(
        path.extension().is_some_and(|ext| ext == "rs"),
        "Use a .rs filename"
    );
    let name = rust_modules::module_name(&path)?;
    let sidecar = crate::files::sidecar(&path);
    crate::files::ensure_absent(store, &path, "The module already exists")?;
    crate::files::ensure_absent(
        store,
        &sidecar,
        "A saved graph already exists for this filename; preserve or move it first",
    )?;
    let declaration =
        module_declaration(store, parent, &path)?.context("Module is already connected")?;
    let updated = format!("{}{declaration}", parent.source);
    syn::parse_file(&updated)?;
    parent.check_snapshot_with(store)?;

    let bundle = http_handler
        .map(|json| -> Result<_> {
            let (graph, args) = if json {
                (Graph::http_echo()?, "body: String")
            } else {
                (Graph::http_health()?, "")
            };
            plan_function_source(
                Path::new(filename),
                &format!("pub async fn {name}({args}) -> axum::response::Response"),
                graph,
            )
        })
        .transpose()?;
    let (source, layout) = if let Some(bundle) = &bundle {
        let relative_sidecar = sidecar.strip_prefix(&directory)?;
        let source = bundle
            .files()
            .find(|(path, _)| *path == Path::new(filename))
            .context("Missing staged module source")?
            .1;
        let layout = bundle
            .files()
            .find(|(path, _)| *path == relative_sidecar)
            .context("Missing staged module layout")?
            .1;
        (source, Some((sidecar.as_path(), layout)))
    } else {
        (&[][..], None)
    };
    store.publish_module(
        PublishModule {
            source_path: &path,
            source,
            layout,
        },
        &mut || parent.save_source_with(store, &updated),
    )?;
    Document::open_with(store, &path)
}
