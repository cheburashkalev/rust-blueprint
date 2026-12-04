use std::{fs, io::Write, path::Path};

use anyhow::{Context, Result, ensure};

use super::document::Document;
use crate::{
    graph::Graph,
    project::{rust_modules, write_function_source},
};

fn module_declaration(parent: &Document, child: &Path) -> Result<Option<String>> {
    let identity = parent.path.canonicalize()?;
    let directory = identity.parent().context("Missing source directory")?;
    let child_directory = child
        .parent()
        .context("Missing module directory")?
        .canonicalize()?;
    ensure!(
        child_directory.starts_with(directory),
        "Choose a module inside the parent source directory"
    );
    let root = identity
        .file_name()
        .is_some_and(|name| name == "main.rs" || name == "lib.rs");
    rust_modules::declaration(&identity, root, child, &parent.source)
}

pub(super) fn connect_module(parent: &mut Document, child: &Path) -> Result<()> {
    let child = child.canonicalize()?;
    ensure!(
        child.extension().is_some_and(|ext| ext == "rs"),
        "Choose a Rust module"
    );
    syn::parse_file(&fs::read_to_string(&child)?)?;
    if let Some(declaration) = module_declaration(parent, &child)? {
        parent.save_source(&format!("{}{declaration}", parent.source))?;
    }
    Ok(())
}

pub(super) fn create_module(
    parent: &mut Document,
    path: &Path,
    http_handler: Option<bool>,
) -> Result<Document> {
    ensure!(!path.exists(), "The module already exists");
    let directory = path
        .parent()
        .context("Missing module directory")?
        .canonicalize()?;
    let path = directory.join(path.file_name().context("Missing module name")?);
    ensure!(
        path.extension().is_some_and(|ext| ext == "rs"),
        "Use a .rs filename"
    );
    let name = rust_modules::module_name(&path)?;
    let sidecar = directory.join(".rust-blueprint").join(format!(
        "{}.json",
        path.file_name()
            .context("Missing filename")?
            .to_string_lossy()
    ));
    ensure!(
        !sidecar.exists(),
        "A saved graph already exists for this filename; preserve or move it first"
    );
    let declaration = module_declaration(parent, &path)?.context("Module is already connected")?;
    let updated = format!("{}{declaration}", parent.source);
    syn::parse_file(&updated)?;
    ensure!(
        fs::read_to_string(&parent.path)? == parent.source,
        "Parent source changed on disk; reopen before creating a module"
    );
    let staging = tempfile::tempdir_in(&directory)?;
    let staged = staging
        .path()
        .join(path.file_name().context("Missing filename")?);
    match http_handler {
        Some(json) => {
            let (graph, args) = if json {
                (Graph::http_echo()?, "body: String")
            } else {
                (Graph::http_health()?, "")
            };
            write_function_source(
                &staged,
                &format!("pub async fn {name}({args}) -> axum::response::Response"),
                graph,
            )?;
        }
        None => fs::write(&staged, "")?,
    }
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    file.write_all(&fs::read(&staged)?)?;
    file.persist_noclobber(&path)?;
    if http_handler.is_some() {
        let name = path
            .file_name()
            .context("Missing filename")?
            .to_string_lossy();
        let views = directory.join(".rust-blueprint");
        fs::create_dir_all(&views)?;
        let mut view = tempfile::NamedTempFile::new_in(&views)?;
        view.write_all(&fs::read(
            staging
                .path()
                .join(".rust-blueprint")
                .join(format!("{name}.json")),
        )?)?;
        view.persist_noclobber(views.join(format!("{name}.json")))?;
    }
    parent.save_source(&updated).context("Module created but parent could not be updated; connect the module after reopening the parent")?;
    Document::open(&path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handler_creation_connects_module_and_preserves_domain_graph() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let main = dir.path().join("main.rs");
        fs::write(&main, "fn main() {}\n")?;
        let mut parent = Document::open(&main)?;
        let child = create_module(&mut parent, &dir.path().join("health.rs"), Some(false))?;
        assert!(fs::read_to_string(main)?.contains("mod health;"));
        assert_eq!(child.select_graph(0)?, Graph::http_health()?);
        assert!(create_module(&mut parent, &child.path, Some(false)).is_err());
        Ok(())
    }
}
