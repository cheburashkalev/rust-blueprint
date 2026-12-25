use super::*;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) fn run_cargo(
    command: &Command,
    input: Receiver<Vec<u8>>,
    reporter: &Reporter,
    cancel: &Receiver<()>,
    root: &Path,
) -> Result<String> {
    let pty = native_pty_system().openpty(PtySize {
        // This is an append-only console, not a screen emulator. Keep long Cargo
        // diagnostic JSON lines from wrapping at a typical terminal width.
        cols: 4096,
        rows: 32,
        pixel_width: 0,
        pixel_height: 0,
    })?;
    let reader = pty.master.try_clone_reader()?;
    let writer = pty.master.take_writer()?;
    let mut launch = CommandBuilder::new(command.get_program());
    launch.args(command.get_args());
    launch.cwd(command.get_current_dir().unwrap_or(root));
    for (key, value) in command.get_envs() {
        if let Some(value) = value {
            launch.env(key, value);
        } else {
            launch.env_remove(key);
        }
    }
    launch.env("CARGO_TERM_COLOR", "never");
    launch.env("CARGO_TERM_PROGRESS_WHEN", "never");

    // portable-pty enables cursor inheritance on Windows. ConPTY can wait
    // during spawn for an answer to the cursor query on its output pipe.
    let writer = Arc::new(Mutex::new(writer));
    let reply_writer = writer.clone();
    let (output, console) = mpsc::channel::<Vec<u8>>();
    let output_worker = thread::spawn(move || {
        struct Output(Sender<Vec<u8>>);
        impl Write for Output {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.0
                    .send(data.to_owned())
                    .map_err(|_| std::io::ErrorKind::BrokenPipe)?;
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut reader = reader;
        let mut clean = strip_ansi_escapes::Writer::new(Output(output));
        let mut buf = [0; 8192];
        let mut query = 0;
        const CURSOR_QUERY: &[u8] = b"\x1b[6n";
        while let Ok(n @ 1..) = reader.read(&mut buf) {
            for &byte in &buf[..n] {
                if byte == CURSOR_QUERY[query] {
                    query += 1;
                    if query == CURSOR_QUERY.len() {
                        if let Ok(mut writer) = reply_writer.lock() {
                            let _ = writer.write_all(b"\x1b[1;1R");
                        }
                        query = 0;
                    }
                } else {
                    query = usize::from(byte == CURSOR_QUERY[0]);
                }
            }
            if clean
                .write_all(&buf[..n])
                .and_then(|()| clean.flush())
                .is_err()
            {
                break;
            }
        }
    });

    let child = pty.slave.spawn_command(launch);
    drop(pty.slave);
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            drop(pty.master);
            let _ = output_worker.join();
            return Err(error);
        }
    };
    let closing = Arc::new(AtomicBool::new(false));
    let writer_closing = closing.clone();
    let input_worker = thread::spawn(move || {
        while !writer_closing.load(Ordering::Relaxed) {
            match input.recv_timeout(Duration::from_millis(35)) {
                Ok(key) => {
                    let Ok(mut writer) = writer.lock() else { break };
                    if writer.write_all(&key).is_err() {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    });

    let source = DiagnosticSource {
        root,
        generated: None,
    };
    let mut build = BuildDiagnostics::default();
    let mut pending = Vec::new();
    let mut consume = |chunk: &[u8], end: bool| {
        pending.extend_from_slice(chunk);
        while let Some(index) = pending.iter().position(|&byte| byte == b'\n') {
            let line: Vec<_> = pending.drain(..=index).collect();
            reporter.cargo_line(&line, &source, &mut build);
        }
        // The application may print a prompt without a newline before waiting.
        // Keep only a trailing incomplete UTF-8 codepoint for the next read.
        if end || build.finished.is_some() {
            let length = if end {
                pending.len()
            } else {
                std::str::from_utf8(&pending)
                    .err()
                    .filter(|error| error.error_len().is_none())
                    .map_or(pending.len(), |error| error.valid_up_to())
            };
            if length > 0 {
                reporter.send(RunEvent::Output(
                    String::from_utf8_lossy(&pending[..length]).into_owned(),
                ));
                pending.drain(..length);
            }
        }
    };
    let outcome = loop {
        for chunk in console.try_iter().take(128) {
            consume(&chunk, false);
        }
        match cancel.recv_timeout(Duration::from_millis(20)) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => {
                let result = terminate(&mut *child).map(|()| "Stopped".to_owned());
                break result;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                break Ok(format!(
                    "Cargo exited with exit code: {}",
                    status.exit_code()
                ));
            }
            Ok(None) => {}
            Err(error) => {
                let _ = terminate(&mut *child);
                break Err(error.into());
            }
        }
    };

    // Drain continuously while ClosePseudoConsole runs; it may flush output.
    closing.store(true, Ordering::Relaxed);
    drop(pty.master);
    for chunk in console {
        consume(&chunk, false);
    }
    consume(&[], true);
    let _ = output_worker.join();
    let _ = input_worker.join();
    outcome
}

fn terminate(child: &mut dyn portable_pty::Child) -> Result<()> {
    if child.try_wait()?.is_none() {
        if !child
            .process_id()
            .is_some_and(|id| terminate_tree(id).unwrap_or(false))
        {
            child.kill()?;
        }
        child.wait()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // .NET Console.ReadKey exercises the native Windows console input queue,
    // unlike a fixture that only reads a byte stream from stdin.
    fn console_fixture(script: &str) -> Result<RunJob> {
        let mut command = Command::new("powershell.exe");
        command.args(["-NoProfile", "-NonInteractive", "-Command", script]);
        let root = std::env::current_dir()?;
        spawn_with_input(None, (), true, move |reporter, cancel, input| {
            run_cargo(
                &command,
                input.context("Expected interactive stdin")?,
                reporter,
                cancel,
                &root,
            )
        })
    }

    fn collect_until(job: &RunJob, needle: &str) -> Result<String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut text = String::new();
        while Instant::now() < deadline {
            match job
                .events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))?
            {
                RunEvent::Output(chunk) => {
                    text.push_str(&chunk);
                    if text.contains(needle) {
                        return Ok(text);
                    }
                }
                RunEvent::Finished(result) => anyhow::bail!("Fixture ended: {}; {text}", result?),
                _ => {}
            }
        }
        anyhow::bail!("Fixture did not print {needle}; {text}")
    }

    fn finished(job: &RunJob) -> Result<String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let RunEvent::Finished(result) = job
                .events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))?
            {
                return result;
            }
        }
    }

    #[test]
    fn arrow_keys_arrive_as_native_windows_console_events() -> Result<()> {
        let job = console_fixture(
            "[Console]::WriteLine('READY'); \
             $keys = 1..4 | ForEach-Object { [Console]::ReadKey($true).Key }; \
             [Console]::WriteLine(('KEYS=' + ($keys -join ',')))",
        )?;
        collect_until(&job, "READY")?;
        for key in [b"\x1b[A", b"\x1b[B", b"\x1b[C", b"\x1b[D"] {
            assert!(job.send_input(key.to_vec()));
        }
        collect_until(&job, "KEYS=UpArrow,DownArrow,RightArrow,LeftArrow")?;
        assert_eq!(finished(&job)?, "Cargo exited with exit code: 0");
        Ok(())
    }

    #[test]
    fn stop_unblocks_a_program_waiting_for_console_input() -> Result<()> {
        let job = console_fixture("[Console]::WriteLine('READY'); [Console]::ReadKey($true)")?;
        collect_until(&job, "READY")?;
        job.stop()?;
        assert_eq!(finished(&job)?, "Stopped");
        Ok(())
    }
}
