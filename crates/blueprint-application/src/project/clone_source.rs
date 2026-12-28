use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};

/// The supported remote and its single destination directory component.
#[derive(Debug)]
pub struct CloneSource<'a> {
    remote: &'a str,
    name: &'a str,
}

impl<'a> CloneSource<'a> {
    pub fn parse(input: &'a str) -> Result<Self> {
        let remote = input.trim();
        ensure!(
            !remote.is_empty()
                && !remote.starts_with('-')
                && !remote
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace() || c == '\\'),
            "Enter an HTTP(S) or SSH repository address"
        );
        let path = if let Some(remainder) = remote
            .strip_prefix("https://")
            .or_else(|| remote.strip_prefix("http://"))
            .or_else(|| remote.strip_prefix("ssh://"))
        {
            let parsed = reqwest::Url::parse(remote)
                .ok()
                .context("Invalid repository URL")?;
            ensure!(parsed.host_str().is_some(), "Repository URL has no host");
            ensure!(
                parsed.scheme() != "ssh" || !parsed.username().is_empty(),
                "SSH repository URL has no user"
            );
            let (_, path) = remainder
                .split_once('/')
                .context("Repository URL has no path")?;
            path.split(['?', '#']).next().unwrap_or("")
        } else {
            let (user, tail) = remote
                .split_once('@')
                .context("Use SSH in user@host:path form")?;
            ensure!(
                !user.is_empty()
                    && user
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)),
                "Invalid SSH user"
            );
            let (host, path) = if let Some(tail) = tail.strip_prefix('[') {
                let (host, path) = tail.split_once("]:").context("Invalid SSH host")?;
                ensure!(
                    host.parse::<std::net::Ipv6Addr>().is_ok(),
                    "Invalid SSH host"
                );
                (host, path)
            } else {
                let (host, path) = tail
                    .split_once(':')
                    .context("Use SSH in user@host:path form")?;
                ensure!(
                    !host.starts_with('-')
                        && host
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c)),
                    "Invalid SSH host"
                );
                (host, path)
            };
            ensure!(
                !host.is_empty() && !path.starts_with(":"),
                "Invalid SSH repository address"
            );
            path
        };
        let stem = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
        let name = stem.strip_suffix(".git").unwrap_or(stem);
        ensure!(
            !name.is_empty()
                && name != "."
                && name != ".."
                && !name.ends_with('.')
                && !name.chars().any(|c| "<>:\"/\\|?*".contains(c)),
            "Invalid repository directory name"
        );
        // Keep the preview portable, including Windows device names.
        let base = name.split('.').next().unwrap_or("").to_ascii_uppercase();
        ensure!(
            !matches!(
                base.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            ) && !["COM", "LPT"]
                .iter()
                .any(|prefix| base.strip_prefix(prefix).is_some_and(|n| matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                ))),
            "Invalid repository directory name"
        );
        Ok(Self { remote, name })
    }

    pub fn remote(&self) -> &str {
        self.remote
    }

    pub fn directory_name(&self) -> &str {
        self.name
    }

    pub fn target(&self, parent: &Path) -> PathBuf {
        parent.join(self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destination_matches_supported_git_addresses() -> Result<()> {
        for (address, name) in [
            ("https://example.com/team/demo.git", "demo"),
            ("http://example.com/demo/", "demo"),
            ("git@example.com:team/my-project.git", "my-project"),
            ("ssh://git@example.com:2200/team/demo.git", "demo"),
            ("dev@[2001:db8::1]:/projects/demo", "demo"),
        ] {
            assert_eq!(
                CloneSource::parse(address)?.target(Path::new("base")),
                Path::new("base").join(name)
            );
        }
        Ok(())
    }

    #[test]
    fn rejects_unsupported_remotes_and_nonportable_paths() {
        for value in [
            "",
            "C:/demo",
            "file:///demo",
            "ssh://example.com/demo",
            "https://example.com",
            "git@example.com:",
            "git@example.com:..",
            "https://example.com/NUL.git",
            "https://example.com/a:b",
        ] {
            assert!(CloneSource::parse(value).is_err(), "{value}");
        }
    }
}
