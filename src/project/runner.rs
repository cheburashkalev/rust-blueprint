use std::{
    fs::{self, File, TryLockError},
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::Duration,
};

use anyhow::{Context, Result};

use super::{
    Problem, Severity, cargo_command, diagnostics::CargoMessage, hide_console, write_project,
};
use crate::dependencies::CargoSetup;

pub enum RunEvent {
    Output(String),
    Problem(Box<Problem>),
    Finished(Result<String>),
}

pub struct RunJob {
    pub events: Receiver<RunEvent>,
    stop: Option<Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl RunJob {
    pub fn stop(&self) -> Result<()> {
        self.stop
            .as_ref()
            .context("Program has already exited")?
            .send(())
            .context("Program has already exited")
    }
}

impl Drop for RunJob {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("The program worker stopped unexpectedly");
        }
    }
}

pub fn run(code: String, setup: CargoSetup, ctx: impl super::WakeUi) -> Result<RunJob> {
    spawn(ctx, move |reporter, cancel| {
        execute(&code, &setup, reporter, cancel)
    })
}

pub fn run_cargo(
    command: Command,
    root: PathBuf,
    isolated_targets: Option<PathBuf>,
    ctx: impl super::WakeUi,
) -> Result<RunJob> {
    cargo_job(command, root, false, isolated_targets, ctx)
}

pub const CHECK_PASSED: &str = "Workspace check finished";

pub fn check_cargo(command: Command, root: PathBuf, ctx: impl super::WakeUi) -> Result<RunJob> {
    cargo_job(command, root, true, None, ctx)
}

fn cargo_job(
    mut command: Command,
    root: PathBuf,
    checking: bool,
    isolated_targets: Option<PathBuf>,
    ctx: impl super::WakeUi,
) -> Result<RunJob> {
    if !checking {
        command.arg("--message-format=json");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    spawn(ctx, move |reporter, cancel| {
        let isolated = isolated_targets
            .as_deref()
            .map(|root| {
                reserve_target(root, &std::env::current_exe()?).with_context(|| {
                    format!(
                        "Could not reserve an isolated Cargo target in {}",
                        root.display()
                    )
                })
            })
            .transpose()?;
        if let Some((target, _)) = &isolated {
            command
                .arg("--target-dir")
                .arg(target)
                .env("CARGO_BUILD_BUILD_DIR", target);
            reporter.send(RunEvent::Output(format!(
                "Using isolated Cargo target: {}\n",
                target.display()
            )));
        }
        let dir = tempfile::tempdir()?;
        let status = monitored(
            &mut command,
            &dir.path().join("cargo.log"),
            reporter,
            cancel,
            true,
            Some(DiagnosticSource {
                root: &root,
                generated: None,
            }),
        )
        .context("Could not run Cargo project")?;
        Ok(match status {
            Some(status) if checking && status.success() => CHECK_PASSED.into(),
            Some(status) if checking => format!("Workspace check failed ({status})"),
            Some(status) => format!("Cargo exited with {status}"),
            None => "Stopped".into(),
        })
    })
}

fn reserve_target(root: &Path, host: &Path) -> Result<(PathBuf, File)> {
    fs::create_dir_all(root)?;
    let host = host.canonicalize()?;
    let root = root.canonicalize()?;
    for index in 0..=u32::MAX {
        let path = root.join(index.to_string());
        // A copy of the IDE launched from this slot can also run the same workspace.
        if host.starts_with(&path) {
            continue;
        }
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(format!("{index}.lock")))?;
        match lock.try_lock() {
            Ok(()) => return Ok((path, lock)),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
    anyhow::bail!("No isolated Cargo target is available")
}

fn spawn(
    ctx: impl super::WakeUi,
    execute: impl FnOnce(&Reporter, &Receiver<()>) -> Result<String> + Send + 'static,
) -> Result<RunJob> {
    let (tx, events) = mpsc::channel();
    let (stop, cancel) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("blueprint-run".into())
        .spawn(move || {
            let reporter = Reporter {
                tx,
                ctx: Box::new(ctx),
            };
            let outcome = execute(&reporter, &cancel);
            reporter.send(RunEvent::Finished(outcome));
        })?;
    Ok(RunJob {
        events,
        stop: Some(stop),
        worker: Some(worker),
    })
}

struct Reporter {
    tx: Sender<RunEvent>,
    ctx: Box<dyn super::WakeUi>,
}

impl Reporter {
    fn send(&self, event: RunEvent) {
        if self.tx.send(event).is_ok() {
            self.ctx.request_repaint();
        }
    }

    fn cargo_line(&self, line: &[u8], source: &DiagnosticSource<'_>, build: &mut BuildDiagnostics) {
        if build.finished.is_some() {
            self.send(RunEvent::Output(String::from_utf8_lossy(line).into_owned()));
            return;
        }
        match serde_json::from_slice::<CargoMessage>(line) {
            Ok(CargoMessage::CompilerMessage {
                message,
                manifest_path,
            }) => {
                let (problem, rendered) =
                    message.into_problem(source.root, manifest_path.as_deref(), source.generated);
                if let Some(problem) = problem {
                    build.has_error |= problem.severity == Severity::Error;
                    self.send(RunEvent::Problem(Box::new(problem)));
                }
                self.send(RunEvent::Output(rendered));
            }
            Ok(CargoMessage::BuildFinished { success }) => build.finished = Some(success),
            Ok(CargoMessage::CompilerArtifact | CargoMessage::BuildScriptExecuted) => {}
            Err(_) => self.send(RunEvent::Output(String::from_utf8_lossy(line).into_owned())),
        }
    }
}

fn execute(
    code: &str,
    setup: &CargoSetup,
    output: &Reporter,
    stop: &Receiver<()>,
) -> Result<String> {
    let dir = tempfile::tempdir()?;
    write_project(code, dir.path(), setup)?;
    let mut cargo = cargo_command(dir.path());
    cargo.args([
        "build",
        "--quiet",
        "--target-dir",
        "target",
        "--message-format=json",
        "--color",
        "never",
    ]);
    if setup.dependencies.is_empty() {
        cargo.arg("--offline");
    }
    if setup.cargo_lock.is_some() {
        cargo.arg("--locked");
    }
    let main = dir.path().join("src/main.rs");
    let Some(status) = monitored(
        &mut cargo,
        &dir.path().join("build.log"),
        output,
        stop,
        false,
        Some(DiagnosticSource {
            root: dir.path(),
            generated: Some(&main),
        }),
    )
    .context("Could not build Rust project")?
    else {
        return Ok("Stopped".into());
    };
    if !status.success() {
        return Ok(format!("Build failed with {status}"));
    }

    let exe = executable(&dir.path().join("target"))?;
    let mut command = Command::new(exe);
    command.current_dir(dir.path());
    hide_console(&mut command);
    Ok(
        match monitored(
            &mut command,
            &dir.path().join("program.log"),
            output,
            stop,
            false,
            None,
        )? {
            Some(status) => format!("Process exited with {status}"),
            None => "Stopped".into(),
        },
    )
}

struct DiagnosticSource<'a> {
    root: &'a Path,
    generated: Option<&'a Path>,
}

#[derive(Default)]
struct BuildDiagnostics {
    finished: Option<bool>,
    has_error: bool,
}

impl BuildDiagnostics {
    fn failure(&self, status: ExitStatus, stderr: &Path) -> Option<Problem> {
        if status.success() || self.finished == Some(true) || self.has_error {
            return None;
        }
        let message = File::open(stderr)
            .ok()
            .and_then(|file| {
                BufReader::new(file)
                    .lines()
                    .map_while(Result::ok)
                    .find_map(|line| line.strip_prefix("error: ").map(str::to_owned))
            })
            .unwrap_or_else(|| format!("Cargo build failed ({status}). See Console for details."));
        Some(Problem {
            explanation: String::new(),
            suggestions: vec![],
            moved_at: Vec::new(),
            related: Vec::new(),
            severity: Severity::Error,
            location: None,
            code: None,
            message,
        })
    }
}

fn monitored(
    command: &mut Command,
    path: &Path,
    output: &Reporter,
    stop: &Receiver<()>,
    cargo_tree: bool,
    diagnostics: Option<DiagnosticSource<'_>>,
) -> Result<Option<ExitStatus>> {
    let file = File::create(path)?;
    let stderr = if diagnostics.is_some() {
        let path = path.with_extension("stderr");
        let file = File::create(&path)?;
        Some((file, File::open(&path)?))
    } else {
        None
    };
    let (stderr, mut stderr_log) = match stderr {
        Some((file, reader)) => (file, Some(reader)),
        None => (file.try_clone()?, None),
    };
    command
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(stderr))
        .stdin(Stdio::null());
    let mut log = BufReader::new(File::open(path)?);
    let mut child = command.spawn()?;
    let mut buffer = [0_u8; 8192];
    let mut partial_line = Vec::new();
    let mut build = BuildDiagnostics::default();
    loop {
        match stop.recv_timeout(Duration::from_millis(35)) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => {
                if child.try_wait()?.is_none() {
                    if (!cargo_tree || !terminate_tree(child.id()).unwrap_or(false))
                        && let Err(error) = child.kill()
                        && child.try_wait()?.is_none()
                    {
                        return Err(error.into());
                    }
                    child.wait()?;
                }
                return Ok(None);
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        let status = child.try_wait()?;
        if let Some(source) = &diagnostics {
            for _ in 0..if status.is_some() { usize::MAX } else { 128 } {
                let count = log.read_until(b'\n', &mut partial_line)?;
                if partial_line.ends_with(b"\n") || (status.is_some() && !partial_line.is_empty()) {
                    output.cargo_line(&partial_line, source, &mut build);
                    partial_line.clear();
                }
                if count == 0 {
                    break;
                }
            }
        }
        // Drain the file after exit, while checking cancellation between chunks of live output.
        if let Some(text_log) = stderr_log
            .as_mut()
            .map(|file| file as &mut dyn Read)
            .or_else(|| diagnostics.is_none().then_some(&mut log as &mut dyn Read))
        {
            loop {
                let len = text_log.read(&mut buffer)?;
                if len == 0 {
                    break;
                }
                output.send(RunEvent::Output(
                    String::from_utf8_lossy(&buffer[..len]).into_owned(),
                ));
                if status.is_none() {
                    break;
                }
            }
        }
        if let Some(status) = status {
            if diagnostics.is_some()
                && let Some(problem) = build.failure(status, &path.with_extension("stderr"))
            {
                output.send(RunEvent::Problem(Box::new(problem)));
            }
            return Ok(Some(status));
        }
    }
}

fn terminate_tree(pid: u32) -> Result<bool> {
    #[cfg(windows)]
    let mut command = Command::new("taskkill.exe");
    #[cfg(windows)]
    command.args(["/PID", &pid.to_string(), "/T", "/F"]);
    #[cfg(unix)]
    let mut command = Command::new("/bin/kill");
    #[cfg(unix)]
    command.args(["-KILL", "--", &format!("-{pid}")]);
    hide_console(&mut command);
    command.stdout(Stdio::null()).stderr(Stdio::null());
    Ok(command
        .status()
        .context("Could not stop the Cargo process tree")?
        .success())
}

fn executable(target: &Path) -> Result<PathBuf> {
    let name = format!("blueprint-program{}", std::env::consts::EXE_SUFFIX);
    let default = target.join("debug").join(&name);
    if default.is_file() {
        return Ok(default);
    }
    for entry in fs::read_dir(target)? {
        let path = entry?.path().join("debug").join(&name);
        if path.is_file() {
            return Ok(path);
        }
    }
    anyhow::bail!("Cargo did not produce the generated program")
}
