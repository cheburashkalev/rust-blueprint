use anyhow::{Context, Result, ensure};
use blueprint_application::registry::{PAGE_SIZE, Release, Reply, Request};
use reqwest::blocking::Client;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
const ROOT: &str = "https://crates.io/api/v1/crates";

#[derive(serde::Deserialize)]
struct PackageDetails {
    versions: Vec<Release>,
}
pub fn fetch(request: Request) -> Result<Reply> {
    let client = Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .user_agent(concat!("Rust-Blueprint/", env!("CARGO_PKG_VERSION")))
        .build()?;
    match request {
        Request::Search { query, page } => {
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
        Request::Versions(name) => {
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

pub fn clone_repo(parent: &Path, url: &str) -> Result<PathBuf> {
    let stem = url
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .and_then(|s| s.rsplit(':').next())
        .map(|s| s.trim_end_matches(".git").to_owned())
        .context("Bad repository URL")?;
    ensure!(
        !stem.is_empty() && stem != "." && stem != "..",
        "Bad repository URL"
    );
    let target = parent.join(&stem);
    ensure!(
        !target.exists(),
        "Folder already exists: {}",
        target.display()
    );
    let status = std::process::Command::new("git")
        .args(["clone", "--", url])
        .current_dir(parent)
        .status()
        .context("git is not installed")?;
    ensure!(status.success(), "git clone failed");
    let manifest = target.join("Cargo.toml");
    ensure!(
        manifest.is_file(),
        "The cloned repository has no Cargo.toml"
    );
    Ok(manifest)
}
