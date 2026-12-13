use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio_util::sync::CancellationToken;

use crate::config::ConfigStore;
use crate::error::{Error, IoContext, Result};
use crate::server::runtime::{Events, ServerRuntime};
use crate::updater::Updater;

/// Legacy data folder in the user's home directory (kept on non-Windows, and
/// preserved on Windows when an existing install already uses it).
pub const LEGACY_DATA_DIR_NAME: &str = ".enshrouded-server-manager";
/// Standard Windows data folder under `%LOCALAPPDATA%` (no leading dot, no
/// spaces for SteamCMD compatibility).
pub const WINDOWS_DATA_DIR_NAME: &str = "EnshroudedServerManager";

/// Choose the app data folder. On Windows, new installs use
/// `%LOCALAPPDATA%\EnshroudedServerManager` (avoiding executable drops under a
/// dot-prefixed `%USERPROFILE%` folder), while existing installs with
/// `%USERPROFILE%\.enshrouded-server-manager` keep using it seamlessly.
pub fn resolve_data_dir(home_dir: Option<&Path>, local_data_dir: Option<&Path>) -> Result<PathBuf> {
  let legacy = home_dir.map(|h| h.join(LEGACY_DATA_DIR_NAME));
  #[cfg(windows)]
  {
    if let Some(ref legacy_dir) = legacy {
      if legacy_dir.is_dir() {
        return Ok(legacy_dir.clone());
      }
    }
    if let Some(local) = local_data_dir {
      return Ok(local.join(WINDOWS_DATA_DIR_NAME));
    }
  }
  #[cfg(not(windows))]
  let _ = local_data_dir;

  legacy.ok_or_else(|| Error::InvalidPath("Couldn't determine the user data directory.".into()))
}

/// Everything the commands share, registered with `app.manage` on startup.
pub struct AppState {
  /// App data directory (see [`resolve_data_dir`]).
  pub data_dir: PathBuf,
  pub config: ConfigStore,
  /// SteamCMD jobs (its own updates, and installing/updating the server
  /// files) run one at a time.
  pub steamcmd_job: JobSlot,
  /// The dedicated server process, when it runs.
  pub runtime: ServerRuntime,
  /// The manager's own updates.
  pub updater: Updater,
}

impl AppState {
  /// `events` receives the running server's status and console output.
  pub fn load(data_dir: PathBuf, events: Arc<dyn Events>) -> Result<Self> {
    std::fs::create_dir_all(&data_dir).at("create", &data_dir)?;
    Ok(Self {
      config: ConfigStore::load(&data_dir)?,
      data_dir,
      steamcmd_job: JobSlot::default(),
      runtime: ServerRuntime::new(events),
      updater: Updater::default(),
    })
  }

  /// Where SteamCMD goes when the app downloads it.
  pub fn managed_steamcmd_dir(&self) -> PathBuf {
    self.data_dir.join("steamcmd")
  }
}

/// Allows one long-running task at a time and lets another command cancel it.
#[derive(Default)]
pub struct JobSlot(Mutex<Option<CancellationToken>>);

impl JobSlot {
  /// Claim the slot, or fail with [`Error::Busy`]. The slot is released when
  /// the returned guard is dropped, however the task ends.
  pub fn start(&self) -> Result<JobGuard<'_>> {
    let mut slot = self.lock();
    if slot.is_some() {
      return Err(Error::Busy);
    }
    let token = CancellationToken::new();
    *slot = Some(token.clone());
    Ok(JobGuard { slot: self, token })
  }

  pub fn cancel(&self) {
    if let Some(token) = self.lock().as_ref() {
      token.cancel();
    }
  }

  pub fn is_busy(&self) -> bool {
    self.lock().is_some()
  }

  fn lock(&self) -> MutexGuard<'_, Option<CancellationToken>> {
    self.0.lock().unwrap_or_else(PoisonError::into_inner)
  }
}

pub struct JobGuard<'a> {
  slot: &'a JobSlot,
  pub token: CancellationToken,
}

impl Drop for JobGuard<'_> {
  fn drop(&mut self) {
    *self.slot.lock() = None;
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn job_slot_is_exclusive_and_released_on_drop() {
    let slot = JobSlot::default();
    let job = slot.start();
    assert!(job.is_ok());
    assert!(matches!(slot.start(), Err(Error::Busy)));

    slot.cancel();
    assert!(job.as_ref().is_ok_and(|j| j.token.is_cancelled()));

    drop(job);
    assert!(!slot.is_busy());
    assert!(slot.start().is_ok());
  }

  #[cfg(windows)]
  #[test]
  fn resolve_data_dir_prefers_local_appdata_unless_legacy_exists() -> Result<()> {
    let home = tempfile::tempdir().at("create", Path::new("home"))?;
    let local = tempfile::tempdir().at("create", Path::new("local"))?;

    // Fresh install uses %LOCALAPPDATA%\EnshroudedServerManager.
    assert_eq!(
      resolve_data_dir(Some(home.path()), Some(local.path()))?,
      local.path().join(WINDOWS_DATA_DIR_NAME)
    );

    // Existing install with legacy folder keeps using it.
    let legacy = home.path().join(LEGACY_DATA_DIR_NAME);
    std::fs::create_dir(&legacy).at("create", &legacy)?;
    assert_eq!(
      resolve_data_dir(Some(home.path()), Some(local.path()))?,
      legacy
    );
    Ok(())
  }
}
