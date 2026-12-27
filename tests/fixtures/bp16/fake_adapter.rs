//! Self-contained DAP peer for framing, ordering and cancellation tests.
use std::io::{self, BufRead, Read, Write};

fn send(body: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    write!(out, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    out.flush()
}

fn main() -> io::Result<()> {
    if std::env::args().nth(1).as_deref() == Some("child") {
        std::thread::sleep(std::time::Duration::from_secs(30));
        return Ok(());
    }
    let mut input = io::stdin().lock();
    let mut child = None;
    for seq in 1.. {
        let mut header = String::new();
        if input.read_line(&mut header)? == 0 {
            break;
        }
        let count = header
            .trim()
            .strip_prefix("Content-Length: ")
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or(io::ErrorKind::InvalidData)?;
        input.read_line(&mut header)?;
        let mut data = vec![0; count];
        input.read_exact(&mut data)?;
        let text = String::from_utf8_lossy(&data);
        if text.contains("\"disconnect\"") {
            break;
        }
        if text.contains("\"initialize\"") {
            let process = std::process::Command::new(std::env::current_exe()?)
                .arg("child")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .spawn()?;
            send(&format!(
                r#"{{"type":"event","event":"process","body":{{"systemProcessId":{}}}}}"#,
                process.id()
            ))?;
            child = Some(process);
            send(r#"{"type":"event","event":"initialized"}"#)?;
        }
        if text.contains("\"rejectLaunch\"") {
            send(&format!(
                r#"{{"type":"response","request_seq":{seq},"success":false,"message":"fixture launch error"}}"#
            ))?;
            continue;
        }
        if text.contains("\"variables\"") {
            continue;
        }
        if text.contains("\"terminate\"") {
            if let Some(mut process) = child.take() {
                process.kill()?;
                process.wait()?;
            }
            send(r#"{"type":"event","event":"exited"}"#)?;
        }
        send(&format!(
            r#"{{"type":"response","request_seq":{seq},"success":true}}"#
        ))?;
    }
    Ok(())
}
