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

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};

/// Environment variable that overrides automatic lookup.
pub const ADAPTER_ENV: &str = "RUST_BLUEPRINT_DAP_ADAPTER";

/// Pinned CodeLLDB release used for automatic installation.
const RELEASE_TAG: &str = "v1.12.1";
const REPO: &str = "vadimcn/codelldb";

// Digests from https://api.github.com/repos/vadimcn/codelldb/releases/tags/v1.12.1
const RELEASES: &[(&str, &str, &str, &str)] = &[
    (
        "windows",
        "x86_64",
        "codelldb-win32-x64.vsix",
        "b87bcc9851a2e502e2c696d0d3b1c4ca5ce2b421f07fceb350f155f77df050b6",
    ),
    (
        "linux",
        "x86_64",
        "codelldb-linux-x64.vsix",
        "5d3cdacc4c6f338468ddfc129d740fafb9d856358831810df717d05fd309600a",
    ),
    (
        "linux",
        "aarch64",
        "codelldb-linux-arm64.vsix",
        "eddb73528c8fe843b24e71a15a60a21367c2b001c1b55af91cec2dcf5dc8cf73",
    ),
    (
        "macos",
        "x86_64",
        "codelldb-darwin-x64.vsix",
        "667739305c94dc9a453d30d60e2933b9565bb57a5e2f9de6d524086d2592b039",
    ),
    (
        "macos",
        "aarch64",
        "codelldb-darwin-arm64.vsix",
        "13297074f9eb4d96387a631a3d844e488d24f68b0354b8b91805118456e89695",
    ),
];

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
    [dir.to_owned(), dir.join("adapter")]
        .into_iter()
        .flat_map(|root| adapter_names().iter().map(move |name| root.join(name)))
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
    for dir in [
        bundled_directory(),
        cache_directory().map(|p| p.join(RELEASE_TAG)),
        cache_directory(),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(found) = find_adapter(&dir) {
            return Some(found);
        }
    }
    None
}

/// Runs on a background thread. Publish only a verified, complete kit.
pub fn install(cancel: &AtomicBool) -> Result<PathBuf> {
    if let Some(path) = resolve_installed() {
        return Ok(path);
    }
    let cache = cache_directory().context("Cannot locate the adapter cache")?;
    install_in(&cache, cancel)
}

fn install_in(cache: &Path, cancel: &AtomicBool) -> Result<PathBuf> {
    use std::io::{Read, Write};
    ensure!(
        !cancel.load(Ordering::Relaxed),
        "Adapter installation cancelled"
    );
    std::fs::create_dir_all(cache)?;
    if let Some(existing) = find_adapter(&cache.join(RELEASE_TAG)) {
        return Ok(existing);
    }
    let staging = tempfile::tempdir_in(cache)?;
    let archive = staging.path().join("release.vsix");
    let (_, _, name, digest) = RELEASES
        .iter()
        .find(|(os, arch, ..)| *os == std::env::consts::OS && *arch == std::env::consts::ARCH)
        .context("No automatic CodeLLDB download for this platform. Choose a local adapter")?;
    let url = format!("https://github.com/{REPO}/releases/download/{RELEASE_TAG}/{name}");
    let mut response = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()?
        .get(url)
        .send()?
        .error_for_status()?;
    let mut file = std::fs::File::create(&archive)?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    let mut total = 0;
    loop {
        ensure!(
            !cancel.load(Ordering::Relaxed),
            "Adapter installation cancelled"
        );
        let count = response.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        total += count;
        ensure!(total <= 80 * 1024 * 1024, "Unexpected adapter archive size");
        hash.update(&buffer[..count]);
        file.write_all(&buffer[..count])?;
    }
    drop(file);
    ensure!(
        hash.finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            == *digest,
        "CodeLLDB checksum mismatch"
    );
    let kit = staging.path().join("kit");
    unpack_archive(&archive, &kit)?;
    ensure!(
        !cancel.load(Ordering::Relaxed),
        "Adapter installation cancelled"
    );
    let destination = cache.join(RELEASE_TAG);
    if let Err(error) = std::fs::rename(&kit, &destination)
        && find_adapter(&destination).is_none()
    {
        return Err(error).context("Cannot publish CodeLLDB in the adapter cache");
    }
    find_adapter(&destination).context("Installed adapter missing")
}

/// Unpack the `.vsix` ZIP layout (`extension/**`) into `dir`.
fn unpack_archive(archive: &Path, dir: &Path) -> Result<PathBuf> {
    let file = std::fs::File::open(archive)
        .with_context(|| format!("Cannot open {}", archive.display()))?;
    let mut zip = zip::ZipArchive::new(file).context("Adapter archive is not a valid ZIP")?;
    let mut extracted = 0usize;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).context("Corrupted adapter archive entry")?;
        let path = entry
            .enclosed_name()
            .context("Invalid adapter archive path")?;
        let Ok(rest) = path.strip_prefix("extension") else {
            continue;
        };
        if rest.as_os_str().is_empty() {
            continue;
        }
        ensure!(
            rest.components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
            "Unexpected adapter archive path"
        );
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
            let rest = rest.to_string_lossy();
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
    use anyhow::Result;

    #[test]
    fn bundled_directory_lives_next_to_the_executable() -> Result<()> {
        let dir = bundled_directory().context("current exe available in tests")?;
        assert_eq!(
            dir.file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            Some("adapters".to_owned())
        );
        Ok(())
    }

    #[test]
    fn installed_layout_survives_relaunch() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let nested = dir.path().join("adapter");
        std::fs::create_dir(&nested)?;
        let file = nested.join(adapter_names()[0]);
        std::fs::write(&file, [])?;
        assert_eq!(find_adapter(dir.path()), Some(file));
        let flat = dir.path().join(adapter_names()[0]);
        std::fs::write(&flat, [])?;
        assert_eq!(find_adapter(dir.path()), Some(flat));
        Ok(())
    }

    #[test]
    #[ignore = "downloads the pinned release to an isolated cache"]
    fn adapter_clean_install_and_offline_discovery() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let installed = install_in(directory.path(), &AtomicBool::new(false))?;
        assert_eq!(
            find_adapter(&directory.path().join(RELEASE_TAG)),
            Some(installed.clone())
        );
        assert_eq!(
            install_in(directory.path(), &AtomicBool::new(false))?,
            installed
        );
        assert_eq!(std::fs::read_dir(directory.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn pinned_release_digests_are_complete() {
        for (_, _, _, digest) in RELEASES {
            assert_eq!(digest.len(), 64);
            assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
        }
    }
}
