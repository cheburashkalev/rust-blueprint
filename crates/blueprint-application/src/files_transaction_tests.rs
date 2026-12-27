use super::*;
use crate::{
    analysis::Analyzer,
    graph::Graph,
    plugins::Plugins,
    ports::{SaveDocument, ValidateRecovery},
};
use std::{collections::BTreeMap, io, sync::Mutex};

const BEFORE: &str = "fn other() {}\nfn original() -> i32 { 18 }\n";
const AFTER: &str = "fn other() {}\nfn renamed() -> i32 { 18 }\n";

struct MemorySource {
    bytes: Mutex<BTreeMap<PathBuf, String>>,
    fail_reopen: bool,
    refuse_move_to: Option<PathBuf>,
}

impl DocumentStore for MemorySource {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let guard = self
            .bytes
            .lock()
            .map_err(|_| io::Error::other("test lock"))?;
        let value = guard.get(path).ok_or(io::ErrorKind::NotFound)?;
        if self.fail_reopen && value == AFTER {
            return Err(io::Error::other("injected read failure after writing"));
        }
        Ok(value.as_bytes().to_vec())
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(path.to_owned())
    }

    fn is_file(&self, path: &Path) -> bool {
        self.bytes.lock().is_ok_and(|data| data.contains_key(path))
    }

    fn entry_kind_no_follow(&self, path: &Path) -> io::Result<EntryKind> {
        self.bytes
            .lock()
            .map_err(|_| io::Error::other("test lock"))?
            .contains_key(path)
            .then_some(EntryKind::File)
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    fn move_to_vacant(&self, from: &Path, to: &Path) -> Result<()> {
        ensure!(
            self.refuse_move_to.as_deref() != Some(to),
            "injected second-move failure"
        );
        let mut data = self
            .bytes
            .lock()
            .map_err(|_| anyhow::anyhow!("test lock"))?;
        ensure!(!data.contains_key(to), "occupied destination");
        let bytes = data.remove(from).context("source missing")?;
        data.insert(to.to_owned(), bytes);
        Ok(())
    }

    fn save_document(&self, _: SaveDocument<'_>) -> Result<()> {
        anyhow::bail!("unexpected document save")
    }

    fn recover_document(&self, _: &Path, _: ValidateRecovery) -> Result<()> {
        Ok(())
    }

    fn check(&self, edit: &FileEdit, redo: bool) -> Result<()> {
        let data = self
            .bytes
            .lock()
            .map_err(|_| anyhow::anyhow!("test lock"))?;
        let expected = if redo {
            edit.before.as_deref()
        } else {
            Some(edit.after.as_str())
        };
        ensure!(
            data.get(&edit.path).map(String::as_str) == expected,
            "concurrent edit"
        );
        Ok(())
    }

    fn write(&self, edit: &FileEdit, redo: bool) -> Result<()> {
        self.check(edit, redo)?;
        let mut data = self
            .bytes
            .lock()
            .map_err(|_| anyhow::anyhow!("test lock"))?;
        if redo {
            data.insert(edit.path.clone(), edit.after.clone());
        } else if let Some(before) = &edit.before {
            data.insert(edit.path.clone(), before.clone());
        } else {
            data.remove(&edit.path);
        }
        Ok(())
    }
}

#[test]
fn symbol_rename_rolls_back_if_reopening_fails_and_can_be_retried() -> Result<()> {
    let active = PathBuf::from("virtual/main.rs");
    let caller = PathBuf::from("virtual/caller.rs");
    let caller_before = "fn call() -> i32 { crate::original() }\n";
    let caller_after = "fn call() -> i32 { crate::renamed() }\n";
    let mut files = MemorySource {
        bytes: Mutex::new(BTreeMap::from([
            (active.clone(), BEFORE.into()),
            (caller.clone(), caller_before.into()),
        ])),
        fail_reopen: true,
        refuse_move_to: None,
    };
    let mut session = EditorSession::new(Graph::empty(), Plugins::default(), Analyzer::default());
    session.install_document(&files, Document::open_with(&files, &active)?, Some(1))?;
    let graph = session.graph.clone();
    let before_tabs = session.tabs.clone();
    let plan = || RenamePlan {
        origin: active.clone(),
        name: "renamed".into(),
        files: vec![
            FileEdit {
                path: active.clone(),
                before: Some(BEFORE.into()),
                after: AFTER.into(),
            },
            FileEdit {
                path: caller.clone(),
                before: Some(caller_before.into()),
                after: caller_after.into(),
            },
        ],
    };
    assert!(plan().needs_review());
    let error = session
        .apply_symbol_rename(&files, plan())
        .err()
        .context("expected injected failure")?;
    assert!(format!("{error:#}").contains("injected read failure"));
    assert_eq!(files.read(&active)?, BEFORE.as_bytes());
    assert_eq!(files.read(&caller)?, caller_before.as_bytes());
    assert_eq!(session.graph, graph);
    assert_eq!(session.tabs, before_tabs);
    assert_eq!(session.function, 1);
    assert_eq!(session.edit_history.undo_len(), 0);

    files.fail_reopen = false;
    session.apply_symbol_rename(&files, plan())?;
    assert_eq!(files.read(&active)?, AFTER.as_bytes());
    assert_eq!(files.read(&caller)?, caller_after.as_bytes());
    assert_eq!(session.function, 1);
    assert_eq!(session.edit_history.undo_len(), 1);
    for (redo, expected, expected_caller) in
        [(false, BEFORE, caller_before), (true, AFTER, caller_after)]
    {
        let change = session
            .navigate_history(&files, redo)?
            .context("expected transaction")?;
        assert!(change.reload_error.is_none());
        assert_eq!(files.read(&active)?, expected.as_bytes());
        assert_eq!(files.read(&caller)?, expected_caller.as_bytes());
        assert_eq!(
            session.document.as_ref().context("document")?.source,
            expected
        );
    }
    Ok(())
}

#[test]
fn move_batch_rolls_back_rewrites_and_previous_move_if_second_move_fails() -> Result<()> {
    let source = PathBuf::from("virtual/module.rs");
    let destination = PathBuf::from("virtual/relocated.rs");
    let layout = sidecar(&source);
    let layout_destination = sidecar(&destination);
    let caller = PathBuf::from("virtual/main.rs");
    let caller_before = "mod module;\n";
    let caller_after = "#[path = \"relocated.rs\"] mod module;\n";
    let initial = BTreeMap::from([
        (caller.clone(), caller_before.to_owned()),
        (source.clone(), "pub fn work() {}".into()),
        (
            layout.clone(),
            "layout bytes that must move unchanged".into(),
        ),
    ]);
    let mut store = MemorySource {
        bytes: Mutex::new(initial.clone()),
        fail_reopen: false,
        refuse_move_to: Some(layout_destination.clone()),
    };
    let execute = |store: &MemorySource| {
        review_commit(
            store,
            vec![(caller.clone(), caller_before.into(), caller_after.into())],
            vec![
                (source.clone(), destination.clone()),
                (layout.clone(), layout_destination.clone()),
            ],
            |_| true,
            "Rename test module",
        )
    };
    assert!(
        execute(&store)
            .err()
            .context("expected move failure")?
            .to_string()
            .contains("injected second-move failure")
    );
    assert_eq!(
        *store
            .bytes
            .lock()
            .map_err(|_| anyhow::anyhow!("test lock"))?,
        initial
    );

    store.refuse_move_to = None;
    let transaction = execute(&store)?.context("rename cancelled")?;
    let change = transaction.explorer.as_ref().context("movement missing")?;
    assert_eq!(store.read(&caller)?, caller_after.as_bytes());
    assert_eq!(
        store.read(&layout_destination)?,
        initial[&layout].as_bytes()
    );
    change.apply(&store, &transaction.files, false)?;
    assert_eq!(
        *store
            .bytes
            .lock()
            .map_err(|_| anyhow::anyhow!("test lock"))?,
        initial
    );
    Ok(())
}
