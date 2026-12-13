//! Starting and stopping child programs without a pseudo-console (ConPTY).
//!
//! Spawning unsigned child executables inside a headless ConPTY triggers
//! behavioral antivirus / EDR quarantines (it looks like a ConPTY reverse
//! shell). Instead, we run SteamCMD and the Enshrouded server as plain
//! background processes via [`tokio::process::Command`] (`CREATE_NO_WINDOW`),
//! tail their own line-flushed log files for live output ([`crate::log_tail`]),
//! and on Windows send a standard Win32 `CTRL_BREAK_EVENT` to the server's
//! process group when asking it to save and shut down.

use std::io;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

/// How the child process's console is configured on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleMode {
  /// Always run with `CREATE_NO_WINDOW`. Used for short-lived tools like
  /// SteamCMD that never need a console control signal.
  Hidden,
  /// Put the child in its own process group (`CREATE_NEW_PROCESS_GROUP`) so
  /// [`ProcessHandle::send_ctrl_break`] can ask it to save and shut down.
  /// When the manager itself has no console (release builds), also passes
  /// `CREATE_NO_WINDOW`; when it already has one (`tauri dev`, tests), the
  /// child shares it silently with redirected stdio so `GenerateConsoleCtrlEvent`
  /// works without detaching the dev console.
  GracefulStop,
}

/// Handle to a running child process.
pub struct ProcessHandle {
  pid: Option<u32>,
  kill_tx: Mutex<Option<oneshot::Sender<()>>>,
}

/// A started child process along with its piped output streams and exit code.
pub struct Spawned {
  pub process: ProcessHandle,
  /// Lines written to stdout (may arrive in 4 KB chunks on Windows pipes).
  pub stdout: mpsc::UnboundedReceiver<String>,
  /// Lines written to stderr (unbuffered in the Windows CRT).
  pub stderr: mpsc::UnboundedReceiver<String>,
  /// Resolves with the exit code once the process has exited (`None` if
  /// terminated by a signal on Unix or unreadable).
  pub exit: oneshot::Receiver<Option<u32>>,
}

/// Start `exe` with `args` in `cwd` as a normal background process.
///
/// Must be called from within a Tokio runtime context.
///
/// # Errors
/// A description of why the process couldn't be created.
pub fn spawn(exe: &Path, args: &[&str], cwd: &Path, mode: ConsoleMode) -> Result<Spawned, String> {
  let mut cmd = Command::new(exe);
  cmd
    .args(args)
    .current_dir(cwd)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

  #[cfg(windows)]
  cmd.creation_flags(win_ctrl::creation_flags(mode));
  #[cfg(not(windows))]
  let _ = mode;

  let mut child = cmd.spawn().map_err(|e| e.to_string())?;
  let pid = child.id();
  let child_stdout = child.stdout.take();
  let child_stderr = child.stderr.take();

  let (stdout_tx, stdout) = mpsc::unbounded_channel();
  if let Some(out) = child_stdout {
    tokio::spawn(drain_pipe(out, stdout_tx));
  }

  let (stderr_tx, stderr) = mpsc::unbounded_channel();
  if let Some(err) = child_stderr {
    tokio::spawn(drain_pipe(err, stderr_tx));
  }

  let (kill_tx, kill_rx) = oneshot::channel();
  let (exit_tx, exit) = oneshot::channel();
  tokio::spawn(async move {
    let status = tokio::select! {
      res = child.wait() => res.ok(),
      _ = kill_rx => {
        let _ = child.start_kill();
        child.wait().await.ok()
      }
    };
    let code = status
      .and_then(|s| s.code())
      .map(|c| u32::from_ne_bytes(c.to_ne_bytes()));
    let _ = exit_tx.send(code);
  });

  Ok(Spawned {
    process: ProcessHandle {
      pid,
      kill_tx: Mutex::new(Some(kill_tx)),
    },
    stdout,
    stderr,
    exit,
  })
}

impl ProcessHandle {
  pub const fn pid(&self) -> Option<u32> {
    self.pid
  }

  /// Send Ctrl+Break to the child's process group so it can save and shut
  /// down cleanly.
  ///
  /// # Errors
  /// If the OS couldn't deliver the signal (e.g. the process already exited).
  pub fn send_ctrl_break(&self) -> io::Result<()> {
    let pid = self
      .pid
      .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "process has no PID"))?;
    #[cfg(windows)]
    {
      win_ctrl::send_ctrl_break(pid)
    }
    #[cfg(not(windows))]
    {
      let _ = pid;
      Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Ctrl+Break is only supported on Windows",
      ))
    }
  }

  /// Force-terminate the child process immediately. No-op if already
  /// terminating or exited.
  pub fn kill(&self) {
    let tx = self
      .kill_tx
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .take();
    if let Some(tx) = tx {
      let _ = tx.send(());
    }
  }
}

/// Continuously drain a child pipe into complete lines so the child can never
/// block on a full OS pipe buffer.
async fn drain_pipe<R: AsyncRead + Unpin>(mut reader: R, tx: mpsc::UnboundedSender<String>) {
  let mut pending = Vec::new();
  let mut buf = [0u8; 8192];
  loop {
    match reader.read(&mut buf).await {
      Ok(0) | Err(_) => break,
      Ok(n) => {
        for &b in &buf[..n] {
          if b == b'\n' || b == b'\r' {
            if let Some(line) = take_line(&mut pending) {
              if tx.send(line).is_err() {
                return;
              }
            }
          } else {
            pending.push(b);
          }
        }
      }
    }
  }
  if let Some(line) = take_line(&mut pending) {
    let _ = tx.send(line);
  }
}

fn take_line(pending: &mut Vec<u8>) -> Option<String> {
  if pending.is_empty() {
    return None;
  }
  let line = String::from_utf8_lossy(pending).trim_end().to_owned();
  pending.clear();
  (!line.is_empty()).then_some(line)
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win_ctrl {
  use std::io;
  use std::sync::{Mutex, PoisonError};
  use std::time::Duration;

  use windows_sys::core::BOOL;
  use windows_sys::Win32::Foundation::{FALSE, TRUE};
  use windows_sys::Win32::System::Console::{
    AttachConsole, FreeConsole, GenerateConsoleCtrlEvent, GetConsoleProcessList,
    SetConsoleCtrlHandler, CTRL_BREAK_EVENT,
  };
  use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};

  use super::ConsoleMode;

  /// A Windows process can only be attached to one console at a time;
  /// serialize attach/signal/detach sequences.
  static CONSOLE_LOCK: Mutex<()> = Mutex::new(());

  /// Whether the current process is already attached to a console (true under
  /// `tauri dev` / `cargo test`, false in release GUI builds).
  fn has_console() -> bool {
    let mut pids = [0u32; 1];
    // SAFETY: `pids` is a valid writable buffer of length 1.
    let count = unsafe { GetConsoleProcessList(pids.as_mut_ptr(), 1) };
    count > 0
  }

  pub fn creation_flags(mode: ConsoleMode) -> u32 {
    match mode {
      ConsoleMode::Hidden => CREATE_NO_WINDOW,
      ConsoleMode::GracefulStop => {
        if has_console() {
          CREATE_NEW_PROCESS_GROUP
        } else {
          CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW
        }
      }
    }
  }

  /// Temporary control handler installed while we send `CTRL_BREAK_EVENT` so
  /// the manager itself can never be terminated by it.
  unsafe extern "system" fn ignore_ctrl_break(ctrl_type: u32) -> BOOL {
    if ctrl_type == CTRL_BREAK_EVENT {
      TRUE
    } else {
      FALSE
    }
  }

  pub fn send_ctrl_break(pid: u32) -> io::Result<()> {
    let _guard = CONSOLE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let had_console = has_console();

    if !had_console {
      // SAFETY: This GUI process has no console; attaching to `pid`'s hidden
      // console lets `GenerateConsoleCtrlEvent` target its process group.
      if unsafe { AttachConsole(pid) } == 0 {
        return Err(io::Error::last_os_error());
      }
    }

    // SAFETY: `ignore_ctrl_break` is a valid `PHANDLER_ROUTINE` callback.
    let handler_installed = unsafe { SetConsoleCtrlHandler(Some(ignore_ctrl_break), TRUE) } != 0;
    // SAFETY: `pid` is the process group ID created via
    // `CREATE_NEW_PROCESS_GROUP` on the console we are attached to.
    let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) };
    let err = if sent == 0 {
      Some(io::Error::last_os_error())
    } else {
      None
    };

    // Give the console host a moment to dispatch the event before removing our
    // handler or detaching from the child's console.
    if sent != 0 {
      std::thread::sleep(Duration::from_millis(50));
    }

    if handler_installed {
      // SAFETY: Removes the exact handler we installed above.
      unsafe {
        SetConsoleCtrlHandler(Some(ignore_ctrl_break), FALSE);
      }
    }

    if !had_console {
      // SAFETY: Detaches only the console we explicitly attached above.
      unsafe {
        FreeConsole();
      }
    }

    match err {
      Some(e) => Err(e),
      None => Ok(()),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[cfg(windows)]
  #[tokio::test]
  async fn spawns_and_captures_stdout_without_conpty() -> Result<(), String> {
    let mut spawned = spawn(
      Path::new("cmd.exe"),
      &["/C", "echo hello-from-pipe"],
      Path::new("."),
      ConsoleMode::Hidden,
    )?;
    let mut lines = Vec::new();
    while let Some(line) = spawned.stdout.recv().await {
      lines.push(line);
    }
    let code = spawned.exit.await.ok().flatten();
    assert_eq!(code, Some(0));
    assert_eq!(lines, ["hello-from-pipe"]);
    Ok(())
  }

  #[cfg(windows)]
  #[tokio::test]
  async fn ctrl_break_stops_child_process_group() -> Result<(), String> {
    // Node's `SIGBREAK` listener is wired directly to Win32 `CTRL_BREAK_EVENT`.
    let mut spawned = spawn(
      Path::new("node"),
      &[
        "-e",
        "process.on('SIGBREAK', () => process.exit(42)); console.log('ready'); setTimeout(() => process.exit(99), 10000);",
      ],
      Path::new("."),
      ConsoleMode::GracefulStop,
    )?;
    // Wait until the script has registered its SIGBREAK handler.
    let ready = tokio::time::timeout(std::time::Duration::from_secs(5), spawned.stdout.recv())
      .await
      .map_err(|_| "child never printed ready".to_owned())?;
    assert_eq!(ready.as_deref(), Some("ready"));

    spawned
      .process
      .send_ctrl_break()
      .map_err(|e| format!("send_ctrl_break failed: {e}"))?;
    let code = tokio::time::timeout(std::time::Duration::from_secs(5), spawned.exit)
      .await
      .map_err(|_| "child didn't exit on Ctrl+Break".to_owned())?
      .ok()
      .flatten();
    assert_eq!(code, Some(42));
    Ok(())
  }
}
