//! Downloads and installs the CodeLLDB DAP adapter on first use.
//!
//! Resolution order:
//! 1. Manual choice from settings (`Settings::dap_adapter`) — checked by the
//!    caller before this module runs.
//! 2. `RUST_BLUEPRINT_DAP_ADAPTER` environment override (CI, custom builds).
//! 3. A copy installed by this program next to the executable or in the
//!    shared per-user cache `%APPDATA%\Rust Blueprint\adapters`.
//! 4. Otherwise `install()` downloads the release archive from GitHub and
//!    unpacks it into the cache so every later session reuses one copy.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};

/// Environment variable that overrides automatic lookup.
pub const ADAPTER_ENV: &str = "RUST_BLUEPRINT_DAP_ADAPTER";

/// Pinned CodeLLDB release used for automatic installation.
const RELEASE_TAG: &str = "v1.12.1";
const REPO: &str = "vicat/CodeLLDB";

#[cfg(windows)]
const ARCHIVE_NAME: &str = "codelldb-win32-x64.vsix";
#[cfg(target_os = "macos")]
const ARCHIVE_NAME: &str = "codelldb-darwin-universal.vsix";
#[cfg(all(unix, not(target_os = "macos")))]
const ARCHIVE_NAME: &str = "codelldb-linux-x64.vsix";

#[cfg(windows)]
fn adapter_names() -> &'static [&'static str] {
    &["codelldb.exe"]
}
#[cfg(not(windows))]
fn adapter_names() -> &'static [&'static str] {
    &["codelldb"]
}

/// Directory shipped with the packaged application, e.g. `<exe>/adapters`.
fn bundled_directory() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join("adapters"))
}

/// Shared per-user cache reused by every workspace on this machine.
fn cache_directory() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("HOME").or_else(|| std::env::var_os("XDG_DATA_HOME"));
    Some(base?.join("Rust Blueprint").join("adapters"))
}

fn find_adapter(dir: &Path) -> Option<PathBuf> {
    adapter_names()
        .iter()
        .map(|name| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Find an adapter installed by a previous session or by packaging,
/// without touching the network.
pub fn resolve_installed() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(ADAPTER_ENV) {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    for dir in [bundled_directory(), cache_directory()].into_iter().flatten() {
        if let Some(found) = find_adapter(&dir) {
            return Some(found);
        }
    }
    None
}

/// Download (first use only) and unpack CodeLLDB into the shared cache.
/// Returns the adapter executable path. Run inside `cx.background_spawn`
/// so the UI stays responsive during the download.
pub async fn install() -> Result<PathBuf> {
    let cache = cache_directory().context("Cannot locate a writable adapter directory")?;
    if let Some(found) = find_adapter(&cache) {
        return Ok(found);
    }
    std::fs::create_dir_all(&cache)
        .with_context(|| format!("Cannot create {}", cache.display()))?;
    let archive_path = cache.join(ARCHIVE_NAME);
    if !archive_path.is_file() {
        download_release(&archive_path).await?;
    }
    unpack_archive(&archive_path, &cache)
}

async fn download_release(path: &Path) -> Result<()> {
    let url = format!(
        "https://github.com/{REPO}/releases/download/{RELEASE_TAG}/{ARCHIVE_NAME}"
    );
    eprintln!("Downloading DAP adapter {RELEASE_TAG} · {url}");
    let response = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()
        .context("Cannot build HTTP client")?
        .get(&url)
        .send()
        .await
        .with_context(|| format!("Cannot download {url}"))?;
    let status = response.status();
    if !status.is_success() {
        bail!("Adapter download failed · HTTP {status} · {url}");
    }
    let bytes = response.bytes().await.context("Truncated adapter archive")?;
    std::fs::write(path, bytes).with_context(|| format!("Cannot save {}", path.display()))?;
    Ok(())
}

/// Unpack the `.vsix` ZIP layout (`extension/**`) into `dir`.
fn unpack_archive(archive: &Path, dir: &Path) -> Result<PathBuf> {
    let file = std::fs::File::open(archive)
        .with_context(|| format!("Cannot open {}", archive.display()))?;
    let mut zip = zip::ZipArchive::new(file).context("Adapter archive is not a valid ZIP")?;
    let mut extracted = 0usize;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).context("Corrupted adapter archive entry")?;
        let name = entry.name().to_owned();
        let Some(rest) = name.strip_prefix("extension/") else {
            continue;
        };
        if rest.is_empty() || rest.contains("..") {
            continue;
        }
        let target = dir.join(rest);
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&target)
            .with_context(|| format!("Cannot write {}", target.display()))?;
        std::io::copy(&mut entry, &mut out)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if rest == "adapter/codelldb"
                || rest.ends_with(".dylib")
                || rest.ends_with(".so")
                || rest.starts_with("lldbbin/")
            {
                let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
            }
        }
        extracted += 1;
    }
    if extracted == 0 {
        bail!("Adapter archive contains no extension files");
    }
    find_adapter(dir)
        .or_else(|| find_adapter(&dir.join("adapter")))
        .context("Adapter executable missing after unpack · delete the cache and retry")
}

/// Human-readable explanation shown when installation cannot complete.
pub fn missing_hint() -> String {
    format!(
        "Automatic install downloads {REPO} {RELEASE_TAG} from GitHub; offline? Set {ADAPTER_ENV} to an existing adapter instead"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context as _, Result};

    #[test]
    fn bundled_directory_lives_next_to_the_executable() -> Result<()> {
        let dir = bundled_directory().context("current exe available in tests")?;
        assert_eq!(
            dir.file_name().map(|name| name.to_string_lossy().into_owned()),
            Some("adapters".to_owned())
        );
        Ok(())
    }

    #[test]
    fn release_archive_matches_platform_name() {
        #[cfg(windows)]
        assert_eq!(ARCHIVE_NAME, "codelldb-win32-x64.vsix");
        #[cfg(target_os = "macos")]
        assert_eq!(ARCHIVE_NAME, "codelldb-darwin-universal.vsix");
    }
}