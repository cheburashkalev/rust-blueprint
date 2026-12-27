use anyhow::{Context, Result, ensure};
use blueprint_application::{
    extension::{Message, Reply, Request, VERSION},
    plugins::{Plugin, Plugins},
};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
};
pub fn load() -> Plugins {
    let plugins = Plugins::default();
    let Ok(exe) = std::env::current_exe() else {
        return plugins;
    };
    let Some(directory) = exe.parent() else {
        return plugins;
    };
    load_from(directory)
}

pub fn load_from(directory: &Path) -> Plugins {
    let mut plugins = Plugins::default();
    let paths = [directory.to_path_buf(), directory.join("plugins")];
    for directory in paths {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(file) = path.file_name().and_then(|file| file.to_str()) else {
                continue;
            };
            if !file.starts_with("rust-blueprint-plugin-")
                || file == format!("rust-blueprint-plugin-http{}", std::env::consts::EXE_SUFFIX)
                || !file.ends_with(std::env::consts::EXE_SUFFIX)
                || path
                    .extension()
                    .is_some_and(|ext| !ext.eq_ignore_ascii_case("exe"))
                || !path.is_file()
            {
                continue;
            }
            if let Ok(Reply::Description(description)) = call(&path, Request::Describe)
                && description.id != "http"
                && !plugins
                    .items
                    .iter()
                    .any(|plugin| plugin.description.id == description.id)
            {
                plugins.items.push(Plugin {
                    call,
                    path,
                    description,
                    enabled: true,
                });
            }
        }
    }
    plugins
}

fn call(path: &Path, request: Request) -> Result<Reply> {
    let mut command = Command::new(path);
    blueprint_application::project::hide_console(&mut command);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Could not start plugin {}", path.display()))?;
    let write_result = {
        let input = child.stdin.take().context("Missing plugin input")?;
        serde_json::to_writer(
            input,
            &Message {
                version: VERSION,
                payload: request,
            },
        )
    };
    let output = child.wait_with_output()?;
    ensure!(
        output.status.success(),
        "Plugin failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    write_result?;
    let reply: Message<Reply> =
        serde_json::from_slice(&output.stdout).context("Invalid plugin response")?;
    ensure!(
        reply.version == VERSION,
        "Unsupported plugin protocol version"
    );
    match reply.payload {
        Reply::Error(error) => anyhow::bail!("{error}"),
        response => Ok(response),
    }
}
