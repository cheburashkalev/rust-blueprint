use std::{
    collections::BTreeMap,
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

use anyhow::{Context, Result};
use reqwest::blocking::Client;
use semver::Version;
use serde::Deserialize;

pub const PAGE_SIZE: usize = 24;
const ROOT: &str = "https://crates.io/api/v1/crates";

pub enum Request {
    Search { query: String, page: usize },
    Versions(String),
}

pub enum Reply {
    Search(SearchResults),
    Versions {
        name: String,
        versions: Vec<Release>,
    },
}

#[derive(Deserialize)]
pub struct SearchResults {
    pub crates: Vec<Package>,
    pub meta: SearchMeta,
}

#[derive(Deserialize)]
pub struct SearchMeta {
    pub total: usize,
}

#[derive(Deserialize)]
pub struct Package {
    pub id: String,
    pub description: Option<String>,
}

#[derive(Deserialize)]
struct PackageDetails {
    versions: Vec<Release>,
}

#[derive(Deserialize)]
pub struct Release {
    #[serde(rename = "num")]
    pub version: Version,
    pub yanked: bool,
    pub features: BTreeMap<String, Vec<String>>,
}

impl Request {
    pub fn spawn(self, ctx: impl crate::project::WakeUi) -> Result<Receiver<Result<Reply>>> {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("crates-io".into())
            .spawn(move || {
                if tx.send(self.fetch()).is_ok() {
                    ctx.request_repaint();
                }
            })?;
        Ok(rx)
    }

    fn fetch(self) -> Result<Reply> {
        let client = Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .user_agent(concat!("Rust-Blueprint/", env!("CARGO_PKG_VERSION")))
            .build()?;
        match self {
            Self::Search { query, page } => {
                let results = client
                    .get(ROOT)
                    .query(&[
                        ("q", query),
                        ("page", page.to_string()),
                        ("per_page", PAGE_SIZE.to_string()),
                    ])
                    .send()
                    .context("Could not reach crates.io")?
                    .error_for_status()
                    .context("crates.io search failed")?
                    .json()?;
                Ok(Reply::Search(results))
            }
            Self::Versions(name) => {
                let mut url = reqwest::Url::parse(ROOT)?;
                url.path_segments_mut()
                    .map_err(|()| anyhow::anyhow!("Invalid crates.io URL"))?
                    .push(&name);
                let details: PackageDetails = client
                    .get(url)
                    .send()
                    .context("Could not reach crates.io")?
                    .error_for_status()
                    .context("Could not load published versions")?
                    .json()?;
                let mut versions = details.versions;
                versions.retain(|release| !release.yanked);
                versions.sort_unstable_by(|a, b| b.version.cmp(&a.version));
                Ok(Reply::Versions { name, versions })
            }
        }
    }
}
