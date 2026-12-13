//! Following log files written by SteamCMD and the Enshrouded server.
//!
//! Both programs flush their own log files line by line even when their stdout
//! is redirected to a pipe (where the Windows CRT buffers stdout in 4 KB
//! chunks). Tailing those files gives us real-time output without attaching a
//! pseudo-console (ConPTY).

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Snapshot of a log file before a process starts, used to tell when the
/// process has rotated/recreated it for the new run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileSnapshot {
  len: u64,
  modified: Option<SystemTime>,
  created: Option<SystemTime>,
}

impl FileSnapshot {
  fn of(path: &Path) -> Option<Self> {
    let meta = fs::metadata(path).ok()?;
    Some(Self {
      len: meta.len(),
      modified: meta.modified().ok(),
      created: meta.created().ok(),
    })
  }
}

/// Incrementally reads complete lines appended to a file.
///
/// Missing or temporarily unreadable files simply yield no lines, so callers
/// can start tailing before a program creates its log directory.
#[derive(Debug)]
pub struct LogTailer {
  path: PathBuf,
  offset: u64,
  pending: String,
  /// When set, wait for the file to be rotated/recreated (or appended to)
  /// before reading, so a previous run's log is never replayed.
  waiting_for_rotation: Option<FileSnapshot>,
  /// Whether at least one line (or rotation) has been observed for this run.
  active: bool,
}

impl LogTailer {
  /// Follow a log file that programs append to (e.g. SteamCMD's
  /// `console_log.txt`, `bootstrap_log.txt`, `content_log.txt`), starting
  /// after whatever is already in it.
  pub fn from_end(path: PathBuf) -> Self {
    let offset = fs::metadata(&path).map_or(0, |m| m.len());
    Self {
      path,
      offset,
      pending: String::new(),
      waiting_for_rotation: None,
      active: false,
    }
  }

  /// Follow a log file that a program rotates/replaces on startup (e.g.
  /// Enshrouded's `enshrouded_server.log`). If the file already exists before
  /// the program starts, ignores it until it disappears, shrinks, is
  /// recreated, or grows.
  pub fn after_rotation(path: PathBuf) -> Self {
    let waiting_for_rotation = FileSnapshot::of(&path);
    Self {
      path,
      offset: 0,
      pending: String::new(),
      waiting_for_rotation,
      active: false,
    }
  }

  /// Whether the log file has produced output (or rotated into a fresh run)
  /// since tailing began.
  pub const fn is_active(&self) -> bool {
    self.active
  }

  /// Complete lines appended since the last call.
  pub fn read_new(&mut self) -> Vec<String> {
    if let Some(prev) = self.waiting_for_rotation {
      match FileSnapshot::of(&self.path) {
        None => {
          // Old log was moved aside; ready to read the new file from byte 0.
          self.waiting_for_rotation = None;
          self.offset = 0;
          self.active = true;
          return Vec::new();
        }
        Some(now) if now.len < prev.len || now.created != prev.created => {
          // Replaced with a fresh file (even if it already has lines in it).
          self.waiting_for_rotation = None;
          self.offset = 0;
          self.active = true;
        }
        Some(now) if now.len > prev.len => {
          // Program appended to the existing file instead of rotating it.
          self.waiting_for_rotation = None;
          self.offset = prev.len;
          self.active = true;
        }
        Some(now) if now.modified != prev.modified => {
          // Rewritten in place to the exact same byte length.
          self.waiting_for_rotation = None;
          self.offset = 0;
          self.active = true;
        }
        Some(_) => return Vec::new(),
      }
    }

    let Ok(mut file) = File::open(&self.path) else {
      return Vec::new();
    };
    let len = file.metadata().map_or(0, |m| m.len());
    if len < self.offset {
      // The log rotated mid-run.
      self.offset = 0;
      self.pending.clear();
    }
    if len == self.offset {
      return Vec::new();
    }
    let mut bytes = Vec::new();
    if file.seek(SeekFrom::Start(self.offset)).is_err() || file.read_to_end(&mut bytes).is_err() {
      return Vec::new();
    }
    if bytes.is_empty() {
      return Vec::new();
    }
    self.offset += bytes.len() as u64;
    self.active = true;
    self.pending.push_str(&String::from_utf8_lossy(&bytes));
    drain_lines(&mut self.pending)
  }

  /// Read any remaining complete lines plus a final unterminated line, once
  /// the writer has exited.
  pub fn drain_all(&mut self) -> Vec<String> {
    let mut lines = self.read_new();
    let tail = self.pending.trim_end_matches(['\r', '\n']).to_owned();
    self.pending.clear();
    if !tail.is_empty() {
      lines.push(tail);
    }
    lines
  }
}

fn drain_lines(pending: &mut String) -> Vec<String> {
  let mut lines = Vec::new();
  while let Some(end) = pending.find('\n') {
    let line: String = pending.drain(..=end).collect();
    lines.push(line.trim_end_matches(['\r', '\n']).to_owned());
  }
  lines
}

/// Strip SteamCMD's `[YYYY-MM-DD HH:MM:SS] ` prefix when present, leaving
/// continuation lines (like multi-line `app_info_print` output) untouched.
pub fn strip_steam_timestamp(line: &str) -> &str {
  let bytes = line.as_bytes();
  if bytes.len() >= 22
    && bytes[0] == b'['
    && bytes[5] == b'-'
    && bytes[8] == b'-'
    && bytes[11] == b' '
    && bytes[14] == b':'
    && bytes[17] == b':'
    && bytes[20] == b']'
    && bytes[21] == b' '
    && bytes[1..5].iter().all(u8::is_ascii_digit)
    && bytes[6..8].iter().all(u8::is_ascii_digit)
    && bytes[9..11].iter().all(u8::is_ascii_digit)
    && bytes[12..14].iter().all(u8::is_ascii_digit)
    && bytes[15..17].iter().all(u8::is_ascii_digit)
    && bytes[18..20].iter().all(u8::is_ascii_digit)
  {
    &line[22..]
  } else {
    line
  }
}

/// Strip Enshrouded's `[I 00:00:00,008] ` log-file prefix (keeping leading
/// indentation intact so ASCII art and indented lists line up). Warnings and
/// errors keep a short `[W] ` / `[E] ` marker.
pub fn format_server_log_line(line: &str) -> String {
  let bytes = line.as_bytes();
  // Format: `[X HH:MM:SS,mmm] ` (17 bytes), e.g. `[I 00:00:00,008] `
  if bytes.len() >= 17
    && bytes[0] == b'['
    && bytes[1].is_ascii_uppercase()
    && bytes[2] == b' '
    && bytes[5] == b':'
    && bytes[8] == b':'
    && bytes[11] == b','
    && bytes[15] == b']'
    && bytes[16] == b' '
    && bytes[3..5].iter().all(u8::is_ascii_digit)
    && bytes[6..8].iter().all(u8::is_ascii_digit)
    && bytes[9..11].iter().all(u8::is_ascii_digit)
    && bytes[12..15].iter().all(u8::is_ascii_digit)
  {
    let rest = &line[17..];
    match bytes[1] {
      b'W' => format!("[W] {rest}"),
      b'E' => format!("[E] {rest}"),
      _ => rest.to_owned(),
    }
  } else {
    line.to_owned()
  }
}

#[cfg(test)]
mod tests {
  use std::io::Write;

  use super::*;

  #[test]
  fn tails_from_end_and_handles_partial_lines_and_rotation() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("console_log.txt");
    fs::write(&path, "old line\r\n")?;

    let mut tailer = LogTailer::from_end(path.clone());
    assert_eq!(tailer.read_new(), Vec::<String>::new());
    assert!(!tailer.is_active());

    {
      let mut f = fs::OpenOptions::new().append(true).open(&path)?;
      f.write_all(b"first\r\npart")?;
    }
    assert_eq!(tailer.read_new(), ["first"]);
    assert!(tailer.is_active());

    {
      let mut f = fs::OpenOptions::new().append(true).open(&path)?;
      f.write_all(b"ial\nlast")?;
    }
    assert_eq!(tailer.read_new(), ["partial"]);
    assert_eq!(tailer.drain_all(), ["last"]);

    // Truncation resets to 0.
    fs::write(&path, "new\n")?;
    assert_eq!(tailer.read_new(), ["new"]);
    Ok(())
  }

  #[test]
  fn after_rotation_skips_previous_run_and_reads_new_file() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("enshrouded_server.log");
    fs::write(&path, "previous run line 1\nprevious run line 2\n")?;

    let mut tailer = LogTailer::after_rotation(path.clone());
    assert_eq!(tailer.read_new(), Vec::<String>::new());
    assert!(!tailer.is_active());

    // Simulate the server moving the old log aside and creating a fresh one.
    fs::rename(&path, dir.path().join("backup.log"))?;
    assert_eq!(tailer.read_new(), Vec::<String>::new());
    assert!(tailer.is_active());

    fs::write(&path, "fresh run line 1\n")?;
    assert_eq!(tailer.read_new(), ["fresh run line 1"]);
    Ok(())
  }

  #[test]
  fn after_rotation_works_when_no_previous_log_exists() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("enshrouded_server.log");

    let mut tailer = LogTailer::after_rotation(path.clone());
    assert_eq!(tailer.read_new(), Vec::<String>::new());

    fs::write(&path, "hello\n")?;
    assert_eq!(tailer.read_new(), ["hello"]);
    assert!(tailer.is_active());
    Ok(())
  }

  #[test]
  fn strips_steam_timestamp_only_when_well_formed() {
    assert_eq!(
      strip_steam_timestamp("[2026-11-15 19:24:28]  Update state (0x61) downloading"),
      " Update state (0x61) downloading"
    );
    assert_eq!(
      strip_steam_timestamp("\t\"name\"\t\t\"Enshrouded\""),
      "\t\"name\"\t\t\"Enshrouded\""
    );
    assert_eq!(
      strip_steam_timestamp("[ 45%] Downloading"),
      "[ 45%] Downloading"
    );
  }

  #[test]
  fn formats_server_log_lines_preserving_indentation() {
    assert_eq!(
      format_server_log_line("[I 00:00:00,008]     /\\ \\"),
      "    /\\ \\"
    );
    assert_eq!(
      format_server_log_line("[W 00:00:00,072] [steam] missing"),
      "[W] [steam] missing"
    );
    assert_eq!(
      format_server_log_line("[E 00:00:00,527] [ecss] boom"),
      "[E] [ecss] boom"
    );
    assert_eq!(format_server_log_line("plain line"), "plain line");
  }
}
