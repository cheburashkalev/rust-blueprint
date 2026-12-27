use std::path::{Path, PathBuf};

use crate::{ports::DocumentStore, project::{CargoAction, CargoConfiguration, CargoProject, CargoTestScope}};

#[derive(Clone, Debug)]
pub struct FailedTest {
    pub name: String,
    pub source: Option<PathBuf>,
    pub line: Option<usize>,
    pub tested_function: Option<String>,
    pub configuration: Option<CargoConfiguration>,
}

#[derive(Default)]
struct ParsedFailure {
    name: String,
    source: Option<PathBuf>,
    line: Option<usize>,
}

fn parse(
    store: &dyn DocumentStore,
    output: &str,
    project: &CargoProject,
    package_id: Option<&str>,
    scope: CargoTestScope,
) -> Vec<FailedTest> {
    let mut failures: Vec<ParsedFailure> = Vec::new();
    let mut current: Option<String> = None;
    for line in output.lines() {
        let line = line.trim();
        if let Some(name) = line
            .strip_prefix("test ")
            .and_then(|line| line.strip_suffix(" ... FAILED"))
        {
            current = Some(name.to_owned());
            if !failures.iter().any(|failure| failure.name == name) {
                failures.push(ParsedFailure {
                    name: name.to_owned(),
                    ..Default::default()
                });
            }
            continue;
        }
        if let Some(name) = line
            .strip_prefix("---- ")
            .and_then(|line| line.strip_suffix(" stdout ----"))
        {
            current = Some(name.to_owned());
            continue;
        }
        if let Some((name, path, line_number)) = panic_location(line) {
            let name = name.or_else(|| current.clone());
            if let Some(name) = name {
                if !failures.iter().any(|failure| failure.name == name) {
                    failures.push(ParsedFailure {
                        name: name.clone(),
                        ..Default::default()
                    });
                }
                if let Some(failure) = failures.iter_mut().find(|failure| failure.name == name) {
                    failure.source = Some(path);
                    failure.line = Some(line_number);
                }
                current = Some(name);
            }
        }
    }

    failures
        .into_iter()
        .map(|failure| {
            let source = failure
                .source
                .as_deref()
                .and_then(|path| resolve_source(store, path, project, package_id, scope, &failure.name));
            let tested_function = source
                .as_deref()
                .zip(failure.line)
                .and_then(|(path, line)| {
                    store.read(path)
                        .ok().and_then(|bytes| String::from_utf8(bytes).ok())
                        .and_then(|text| function_marker_before_line(&text, line))
                });
            FailedTest {
                name: failure.name,
                source,
                line: failure.line,
                tested_function,
                configuration: None,
            }
        })
        .collect()
}

fn panic_location(line: &str) -> Option<(Option<String>, PathBuf, usize)> {
    let (test_name, location) = if let Some(rest) = line.strip_prefix("thread '") {
        let (name, rest) = rest.split_once("' panicked at ")?;
        (Some(name.to_owned()), rest)
    } else {
        (None, line.strip_prefix("panicked at ")?)
    };
    let location = location.trim().trim_matches(['`', '\'', '"']);
    let parts = location.split(':').collect::<Vec<_>>();
    for column_index in (2..parts.len()).rev() {
        let Ok(column) = parts[column_index]
            .trim_matches([' ', '\'', '"'])
            .parse::<usize>()
        else {
            continue;
        };
        let Ok(line_number) = parts[column_index - 1]
            .trim_matches([' ', '\'', '"'])
            .parse::<usize>()
        else {
            continue;
        };
        let path = parts[..column_index - 1]
            .join(":")
            .trim_matches([' ', '`', '\'', '"'])
            .to_owned();
        if !path.is_empty() && line_number > 0 && column > 0 {
            return Some((test_name, PathBuf::from(path), line_number));
        }
    }
    None
}

fn resolve_source(
    store: &dyn DocumentStore,
    source: &Path,
    project: &CargoProject,
    package_id: Option<&str>,
    scope: CargoTestScope,
    test_name: &str,
) -> Option<PathBuf> {
    if source.is_absolute() && store.is_file(source) {
        return store
            .canonicalize(source)
            .ok()
            .or_else(|| Some(source.to_owned()));
    }
    let packages = project.packages.iter().filter(|package| {
        scope == CargoTestScope::Workspace || package_id.is_none_or(|id| package.id() == id)
    });
    let mut candidates = Vec::new();
    for package in packages {
        if let Some(root) = package.manifest_path.parent() {
            let candidate = root.join(source);
            if store.is_file(&candidate) {
                candidates.push(store.canonicalize(&candidate).unwrap_or(candidate));
            }
        }
    }
    let workspace_candidate = project.workspace_root.join(source);
    if store.is_file(&workspace_candidate) {
        candidates.push(
            store
                .canonicalize(&workspace_candidate)
                .unwrap_or(workspace_candidate),
        );
    }
    candidates.sort();
    candidates.dedup();
    if candidates.len() == 1 {
        return candidates.pop();
    }
    let leaf = test_name.rsplit("::").next()?;
    let matching = candidates
        .iter()
        .filter(|candidate| {
            store.read(candidate).ok().and_then(|bytes| String::from_utf8(bytes).ok()).is_some_and(|source| {
                source.contains(&format!("fn {leaf}")) || source.contains(&format!("fn {leaf} ("))
            })
        })
        .cloned()
        .collect::<Vec<_>>();
    matching
        .first()
        .cloned()
        .or_else(|| candidates.first().cloned())
}

fn function_marker_before_line(source: &str, line: usize) -> Option<String> {
    const MARKER: &str = "// Rust Blueprint test target: ";
    let mut lines = source.lines().take(line).collect::<Vec<_>>();
    lines.reverse();
    lines
        .into_iter()
        .take(16)
        .find_map(|line| line.trim().strip_prefix(MARKER).map(str::to_owned))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use std::fs;

    struct Local;
    impl DocumentStore for Local {
        fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> { fs::read(path) }
        fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> { fs::canonicalize(path) }
        fn is_file(&self, path: &Path) -> bool { path.is_file() }
        fn save_document(&self, _: crate::ports::SaveDocument<'_>) -> Result<()> { anyhow::bail!("read-only test") }
        fn recover_document(&self, _: &Path, _: crate::ports::ValidateRecovery) -> Result<()> { anyhow::bail!("read-only test") }
        fn check(&self, _: &crate::history::FileEdit, _: bool) -> Result<()> { anyhow::bail!("read-only test") }
        fn write(&self, _: &crate::history::FileEdit, _: bool) -> Result<()> { anyhow::bail!("read-only test") }
    }

    #[test]
    fn maps_test_panics_to_generated_source_and_function_marker() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let manifest = crate::project::test_source_manifest(directory.path(), "src/lib.rs");
        fs::create_dir_all(directory.path().join("src"))?;
        let source = "fn calculate() -> i32 { 1 }\n\n#[cfg(test)]\nmod rust_blueprint_tests_calculate {\n    #[test]\n    fn test_calculate() {\n        // Rust Blueprint test target: calculate\n        let actual = calculate();\n        assert_eq!(actual, 2);\n    }\n}\n";
        fs::write(directory.path().join("src/lib.rs"), source)?;
        manifest?;
        let project = CargoProject::open(&directory.path().join("Cargo.toml"))?;
        let failures = parse(
            &Local,
            "test rust_blueprint_tests_calculate::test_calculate ... FAILED\n---- rust_blueprint_tests_calculate::test_calculate stdout ----\nthread 'rust_blueprint_tests_calculate::test_calculate' panicked at src/lib.rs:9:9:\n",
            &project,
            None,
            CargoTestScope::Workspace,
        );
        assert_eq!(failures.len(), 1);
        assert_eq!(
            failures[0].source.as_deref(),
            Some(
                directory
                    .path()
                    .join("src/lib.rs")
                    .canonicalize()?
                    .as_path()
            )
        );
        assert_eq!(failures[0].line, Some(9));
        assert_eq!(failures[0].tested_function.as_deref(), Some("calculate"));
        Ok(())
    }

    #[test]
    fn reads_windows_paths_from_panic_locations() -> Result<()> {
        let (name, path, line) =
            panic_location("thread 'tests::bad' panicked at C:\\workspace\\src\\lib.rs:17:4:")
                .ok_or_else(|| anyhow::anyhow!("panic location"))?;
        assert_eq!(name.as_deref(), Some("tests::bad"));
        assert_eq!(path, PathBuf::from("C:\\workspace\\src\\lib.rs"));
        assert_eq!(line, 17);
        Ok(())
    }
}


impl crate::session::EditorSession {
    pub fn record_failed_tests(&mut self, store: &dyn DocumentStore, console: &str) {
        let Some(project) = &self.project else { return };
        let configuration = self.active_cargo_configuration.as_ref()
            .filter(|configuration| configuration.action == CargoAction::Test);
        self.test_failures = parse(store, console, project,
            configuration.map(|config| config.package_id.as_str()),
            configuration.map_or(CargoTestScope::Target, |config| config.test_scope));
        for failure in &mut self.test_failures {
            failure.configuration = configuration.cloned();
        }
    }
}
