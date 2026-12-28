use anyhow::{Context, Result, ensure};
use blueprint_application::project::CloneSource;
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

fn clone_command(source: &CloneSource<'_>, parent: &Path) -> std::process::Command {
    let mut git = std::process::Command::new("git");
    git.arg("clone")
        .arg("--")
        .arg(source.remote())
        .arg(source.directory_name())
        .current_dir(parent)
        .env("GIT_ALLOW_PROTOCOL", "http:https:ssh")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    crate::project::hide_console(&mut git);
    git
}

pub fn clone_repo(parent: &Path, url: &str) -> Result<PathBuf> {
    let source = CloneSource::parse(url)?;
    let parent = parent
        .canonicalize()
        .context("The selected parent directory is unavailable")?;
    let target = source.target(&parent);
    // Atomic reservation rejects any existing entry, including dangling links.
    std::fs::create_dir(&target)
        .with_context(|| format!("Could not create {}", target.display()))?;
    let cloned = clone_command(&source, &parent)
        .status()
        .context("Could not start Git")
        .and_then(|status| {
            ensure!(status.success(), "Git clone failed ({status})");
            Ok(())
        });
    if let Err(error) = cloned {
        // Only remove a still-empty directory. Never recursively delete data.
        let _ = std::fs::remove_dir(&target);
        return Err(error);
    }
    // The editor owns post-clone compatibility and keeps the local copy.
    Ok(target.join("Cargo.toml"))
}

#[cfg(test)]
mod clone_tests {
    use super::*;

    #[test]
    fn clone_is_a_fixed_git_command_with_explicit_remote_and_destination() -> Result<()> {
        let source = CloneSource::parse("https://example.com/team/demo.git")?;
        let parent = Path::new("fixture");
        let command = clone_command(&source, parent);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(command.get_program(), "git");
        assert_eq!(
            args,
            [
                std::ffi::OsStr::new("clone"),
                std::ffi::OsStr::new("--"),
                std::ffi::OsStr::new(source.remote()),
                std::ffi::OsStr::new("demo")
            ]
        );
        Ok(())
    }
}
