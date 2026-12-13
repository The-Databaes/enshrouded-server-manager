//! Running SteamCMD to completion with live output.
//!
//! SteamCMD runs as a plain background process (`CREATE_NO_WINDOW`, no ConPTY)
//! while we tail its own line-flushed `logs/console_log.txt` and
//! `logs/bootstrap_log.txt` for real-time progress and console lines. If
//! SteamCMD exits without writing to its logs (e.g. a startup failure or a
//! non-standard build), its piped stdout is emitted as a fallback.

use std::path::Path;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::output::is_notable_bootstrap_line;
use crate::error::{Error, Result};
use crate::log_tail::{strip_steam_timestamp, LogTailer};
use crate::process::{self, ConsoleMode};

/// How often SteamCMD's log files are polled while it runs.
const POLL_INTERVAL: Duration = Duration::from_millis(150);

/// Run `exe` with `args` from its own folder (SteamCMD writes next to
/// itself), calling `on_line` with each line as it appears. Returns the exit
/// code. Cancelling `cancel` kills the process and returns
/// [`Error::Cancelled`].
pub async fn run(
  exe: &Path,
  args: &[&str],
  cancel: &CancellationToken,
  mut on_line: impl FnMut(&str),
) -> Result<u32> {
  let cwd = exe.parent().unwrap_or(Path::new("."));
  let logs_dir = cwd.join("logs");
  let mut console_log = LogTailer::from_end(logs_dir.join("console_log.txt"));
  let mut bootstrap_log = LogTailer::from_end(logs_dir.join("bootstrap_log.txt"));

  let process::Spawned {
    process,
    mut stdout,
    mut stderr,
    mut exit,
  } = process::spawn(exe, args, cwd, ConsoleMode::Hidden)
    .map_err(|e| Error::SteamCmd(format!("Couldn't start {}: {e}", exe.display())))?;

  let mut tick = tokio::time::interval(POLL_INTERVAL);
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

  let mut fallback_stdout = Vec::new();
  let mut emitted_from_logs = false;
  let mut stdout_open = true;
  let mut stderr_open = true;
  let mut cancelled = false;
  let exit_code: Option<u32>;

  loop {
    tokio::select! {
      () = cancel.cancelled(), if !cancelled => {
        cancelled = true;
        process.kill();
      }
      code = &mut exit => {
        exit_code = code.ok().flatten();
        break;
      }
      line = stdout.recv(), if stdout_open => match line {
        Some(line) => fallback_stdout.push(line),
        None => stdout_open = false,
      },
      line = stderr.recv(), if stderr_open => match line {
        Some(line) => on_line(&line),
        None => stderr_open = false,
      },
      _ = tick.tick() => {
        emitted_from_logs |= flush_logs(&mut bootstrap_log, &mut console_log, &mut on_line, false);
      }
    }
  }

  // Drain any remaining lines written to the logs or pipes right before exit.
  emitted_from_logs |= flush_logs(&mut bootstrap_log, &mut console_log, &mut on_line, true);
  while let Ok(line) = stderr.try_recv() {
    on_line(&line);
  }
  while let Ok(line) = stdout.try_recv() {
    fallback_stdout.push(line);
  }
  if !emitted_from_logs {
    for line in &fallback_stdout {
      on_line(line);
    }
  }

  if cancelled {
    return Err(Error::Cancelled);
  }
  Ok(exit_code.unwrap_or(u32::MAX))
}

fn flush_logs(
  bootstrap_log: &mut LogTailer,
  console_log: &mut LogTailer,
  on_line: &mut impl FnMut(&str),
  final_drain: bool,
) -> bool {
  let mut emitted = false;
  let bootstrap_lines = if final_drain {
    bootstrap_log.drain_all()
  } else {
    bootstrap_log.read_new()
  };
  for raw in bootstrap_lines {
    let text = strip_steam_timestamp(&raw);
    if is_notable_bootstrap_line(text) {
      on_line(text);
      emitted = true;
    }
  }

  let console_lines = if final_drain {
    console_log.drain_all()
  } else {
    console_log.read_new()
  };
  for raw in console_lines {
    let text = strip_steam_timestamp(&raw);
    if !text.trim().is_empty() {
      on_line(text);
      emitted = true;
    }
  }
  emitted
}
