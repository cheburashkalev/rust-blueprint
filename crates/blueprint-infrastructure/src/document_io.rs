use super::*;

fn sidecar_path(identity: &Path) -> Result<std::path::PathBuf> {
    let mut name = identity
        .file_name()
        .context("Missing source name")?
        .to_os_string();
    name.push(".json");
    Ok(identity.with_file_name(".rust-blueprint").join(name))
}

fn read_optional(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
pub(super) fn save(request: blueprint_application::ports::SaveDocument<'_>) -> Result<()> {
    let path = request.path;
    let identity = request.identity;
    let layout = sidecar_path(identity)?;
    let journal = layout.with_extension("json.pending");
    let check_pair = || -> Result<()> {
        ensure!(
            read_optional(&layout)?.as_deref() == request.layout_before,
            "Graph layout changed on disk. Reopen the file before saving."
        );
        ensure!(
            fs::canonicalize(path)? == identity
                && fs::read(identity)? == request.source_before.as_bytes(),
            "{} changed on disk. Reopen it before saving.",
            path.display()
        );
        Ok(())
    };
    let check_snapshot = || -> Result<()> {
        ensure!(
            !journal.try_exists()?,
            "Unfinished save. Reopen the file before saving."
        );
        check_pair()
    };
    check_snapshot()?;
    fs::create_dir_all(layout.parent().context("Missing sidecar directory")?)?;
    let view = stage(&layout, request.layout_after)?;

    // A layout-only save must not replace the Rust file or invalidate Cargo artifacts.
    if request.source_before == request.source_after {
        check_snapshot()?;
        view.persist(&layout)
            .context("Graph layout could not be saved. Retry Save.")?;
        return Ok(());
    }

    let rust = stage(identity, request.source_after.as_bytes())?;
    rust.as_file()
        .set_permissions(fs::metadata(identity)?.permissions())?;
    // Keep the existing journal format readable by older editors.
    #[derive(serde::Serialize)]
    struct Pending<'a> {
        version: u32,
        source_before: &'a str,
        source_after: &'a str,
        layout_before: Option<&'a str>,
        layout_after: &'a str,
    }
    let pending = Pending {
        version: 1,
        source_before: request.source_before,
        source_after: request.source_after,
        layout_before: request.layout_before.map(std::str::from_utf8).transpose()?,
        layout_after: std::str::from_utf8(request.layout_after)?,
    };
    check_snapshot()?;
    let journal_file = stage(&journal, &serde_json::to_vec(&pending)?)?;
    journal_file
        .as_file()
        .try_lock()
        .context("Cannot lock pending save")?;
    let _lock = journal_file
        .persist_noclobber(&journal)
        .context("Another save is pending. Reopen the file.")?;
    check_pair()?;
    rust.persist(identity)?;
    ensure!(
        read_optional(&layout)?.as_deref() == request.layout_before
            && fs::read(identity)? == request.source_after.as_bytes(),
        "Files changed while saving. Reopen to recover the graph."
    );
    view.persist(layout)
        .context("Rust source saved. Reopen the file to recover the graph layout.")?;
    fs::remove_file(journal).context("Save finished. Reopen to clear the pending save.")?;
    Ok(())
}

pub(super) fn recover(
    identity: &Path,
    validate: blueprint_application::ports::ValidateRecovery,
) -> Result<()> {
    let layout = sidecar_path(identity)?;
    let journal = layout.with_extension("json.pending");
    let file = match fs::File::options().read(true).write(true).open(&journal) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    file.try_lock()
        .context("A save is still in progress. Reopen after it finishes.")?;
    #[derive(serde::Deserialize)]
    struct Pending {
        version: u32,
        source_before: String,
        source_after: String,
        layout_before: Option<String>,
        layout_after: String,
    }
    let pending: Pending = serde_json::from_reader(std::io::BufReader::new(&file))
        .with_context(|| format!("Cannot read {}", journal.display()))?;
    ensure!(
        pending.version == 1,
        "Unknown recovery format in {}",
        journal.display()
    );
    let before = pending.layout_before.as_deref().map(str::as_bytes);
    let after = pending.layout_after.as_bytes();
    let current_source = fs::read_to_string(identity)?;
    let current_layout = read_optional(&layout)?;
    let current = current_layout.as_deref();
    if current_source == pending.source_after && current == before {
        validate(&current_source, current, after)?;
        let staged = stage(&layout, after)?;
        ensure!(
            read_optional(&layout)? == current_layout
                && fs::read_to_string(identity)? == current_source,
            "Files changed during recovery"
        );
        staged.persist(&layout)?;
    } else {
        ensure!(
            (current_source == pending.source_before && current == before)
                || (current_source == pending.source_after && current == Some(after)),
            "Files changed outside the editor. Preserve {} for comparison.",
            journal.display()
        );
    }
    fs::remove_file(journal)?;
    Ok(())
}


pub(super) fn copy(
    request: blueprint_application::ports::CopyDocument<'_>,
    write_view: &mut dyn FnMut(&Path) -> Result<()>,
) -> Result<PathBuf> {
    let name = Path::new(request.filename);
    ensure!(name.file_name() == Some(request.filename), "Invalid source name");
    let directory = tempfile::Builder::new().prefix("blueprint-copy-").tempdir_in(request.parent)?;
    let path = directory.path().join(name);
    fs::write(&path, request.source)?;
    if let Some(bytes) = request.layout {
        let layout = sidecar_path(&path)?;
        fs::create_dir_all(layout.parent().context("Missing copy directory")?)?;
        fs::write(layout, bytes)?;
    }
    write_view(&path)?;
    Ok(directory.keep().join(name))
}
