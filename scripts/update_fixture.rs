#![forbid(unsafe_code)]
#![windows_subsystem = "windows"]
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn main() -> io::Result<()> {
    let marker = std::env::var_os("UPDATE_TEST_MARKER").ok_or(io::ErrorKind::InvalidInput)?;
    let Some(helper) = std::env::args_os().nth(1) else {
        return std::fs::write(marker, env!("TEST_VERSION"));
    };
    let mut child = Command::new(helper)
        .arg("-install")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let plan = std::env::var("UPDATE_TEST_PLAN").map_err(io::Error::other)?;
    writeln!(pipe, "{plan}")?;
    let mut line = String::new();
    BufReader::new(child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?).read_line(&mut line)?;
    if line.trim() != "ready" {
        return Err(io::Error::other(line));
    }
    if std::env::args().nth(2).as_deref() == Some("cancel") {
        drop(pipe);
        if !child.wait()?.success() {
            return Err(io::Error::other("helper failed"));
        }
    } else {
        writeln!(pipe, "commit")?;
        std::thread::sleep(std::time::Duration::from_millis(450));
    }
    Ok(())
}
