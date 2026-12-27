use super::*;

fn change(manifest: PathBuf, key: &str, dependency: Option<Dependency>) -> DependencyEdit {
    DependencyEdit {
        manifest,
        kind: DependencyKind::Normal,
        target: None,
        key: key.into(),
        package: "semver".into(),
        dependency,
    }
}

#[test]
fn edits_preserve_alias_scope_options_and_unrelated_manifest_content() -> Result<()> {
    let source = "# Keep this comment\r\n[package]\r\nname = 'fixture'\r\nversion = '0.1.0'\r\nedition = '2024'\r\n[dependencies]\r\nsemver = '1'\r\n[target.'cfg(windows)'.dev-dependencies]\r\nversions = { package = 'semver', version = '1', optional = true, features = ['std'] }\r\n";
    let mut edit = change(
        PathBuf::new(),
        "versions",
        Some(Dependency {
            version: "=1.0.28".into(),
            features: vec!["serde".into()],
            default_features: false,
        }),
    );
    edit.kind = DependencyKind::Development;
    edit.target = Some("cfg(windows)".into());
    let updated = edit_manifest(source, &edit)?;
    assert!(updated.starts_with("# Keep this comment\r\n[package]\r\n"));
    assert!(!updated.contains("\r\r\n"));
    let document = updated.parse::<DocumentMut>()?;
    assert_eq!(document["dependencies"]["semver"].as_str(), Some("1"));
    let dependency = &document["target"]["cfg(windows)"]["dev-dependencies"]["versions"];
    assert_eq!(dependency["package"].as_str(), Some("semver"));
    assert_eq!(dependency["version"].as_str(), Some("=1.0.28"));
    assert_eq!(dependency["optional"].as_bool(), Some(true));
    assert_eq!(dependency["default-features"].as_bool(), Some(false));
    assert_eq!(
        dependency["features"]
            .as_array()
            .context("Missing features")?
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>(),
        ["serde"]
    );
    Ok(())
}

/// In-memory storage isolates the dependency transaction from filesystem side effects.
struct MemoryManifest {
    contents: std::sync::Mutex<String>,
    external_edit_after_update: bool,
}

impl ManifestStore for MemoryManifest {
    fn canonicalize(&self, path: &Path) -> Result<PathBuf> {
        Ok(path.to_owned())
    }

    fn read(&self, _: &Path) -> Result<String> {
        Ok(self
            .contents
            .lock()
            .map_err(|_| anyhow::anyhow!("lock poisoned"))?
            .clone())
    }

    fn replace(&self, _: &Path, expected: &str, updated: &str) -> Result<()> {
        let mut current = self
            .contents
            .lock()
            .map_err(|_| anyhow::anyhow!("lock poisoned"))?;
        ensure!(*current == expected, "manifest changed on disk");
        *current = if self.external_edit_after_update {
            String::from("third-party manifest edit")
        } else {
            updated.to_owned()
        };
        Ok(())
    }
}

#[test]
fn failed_resolution_rolls_back_manifest_through_the_port() -> Result<()> {
    for external_edit_after_update in [false, true] {
        let original = "[package]\nname='fixture'\nversion='0.1.0'\n[dependencies]\nsemver='1'\n";
        let manifests = MemoryManifest {
            contents: std::sync::Mutex::new(original.into()),
            external_edit_after_update,
        };
        let path = Path::new("some-workspace/Cargo.toml");
        let edit = change(path.to_owned(), "semver", None);
        let fail =
            |_: &super::super::CargoInvocation| Err(std::io::Error::other("simulated Cargo failure"));
        let Err(error) = manage_with(path, Some(&edit), fail, &manifests, |_, _, _, _| {
            anyhow::bail!("rustdoc must not run after failed dependency resolution")
        }) else {
            anyhow::bail!("expected dependency resolution to fail")
        };
        if external_edit_after_update {
            assert!(format!("{error:#}").contains("Could not restore Cargo.toml"));
            assert_eq!(manifests.read(path)?, "third-party manifest edit");
        } else {
            assert!(format!("{error:#}").contains("simulated Cargo failure"));
            assert_eq!(manifests.read(path)?, original);
        }
    }
    Ok(())
}
