use std::{collections::BTreeMap, fmt::Write};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(transparent)]
pub struct Dependencies(BTreeMap<String, Dependency>);

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Dependency {
    pub version: String,
    pub features: Vec<String>,
    pub default_features: bool,
}

impl Dependencies {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Dependency)> {
        self.0
            .iter()
            .map(|(name, dependency)| (name.as_str(), dependency))
    }

    pub fn insert(&mut self, name: String, dependency: Dependency) -> Result<()> {
        dependency.validate(&name)?;
        self.0.insert(name, dependency);
        Ok(())
    }

    pub fn remove(&mut self, name: &str) {
        self.0.remove(name);
    }

    pub fn validate(&self) -> Result<()> {
        for (name, dependency) in self.iter() {
            dependency.validate(name)?;
        }
        Ok(())
    }

    pub fn write_manifest(&self, manifest: &mut String) -> Result<()> {
        self.validate()?;
        if self.is_empty() {
            return Ok(());
        }
        manifest.push_str("\n[dependencies]\n");
        for (name, dep) in self.iter() {
            writeln!(
                manifest,
                "{name} = {{ version = {:?}, default-features = {}, features = {:?} }}",
                dep.version, dep.default_features, dep.features
            )?;
        }
        Ok(())
    }
}

impl Dependency {
    fn validate(&self, name: &str) -> Result<()> {
        ensure!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_')),
            "Enter a valid crates.io package name"
        );
        semver::VersionReq::parse(&self.version)
            .with_context(|| format!("Invalid version requirement for {name}"))?;
        ensure!(
            self.features.iter().all(|feature| !feature.is_empty()
                && feature.bytes().all(
                    |ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_' | b'+' | b'.')
                )),
            "Enter feature names separated by commas"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct CargoSetup {
    #[serde(default, skip_serializing_if = "Dependencies::is_empty")]
    pub dependencies: Dependencies,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cargo_lock: Option<Lockfile>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Lockfile {
    pub content: String,
    pub versions: BTreeMap<String, String>,
}
