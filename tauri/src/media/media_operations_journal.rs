use std::{
  collections::HashSet,
  fs::{self, File, OpenOptions},
  io::{Read, Write},
  path::{Path, PathBuf},
  sync::{Mutex, OnceLock},
  time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::fs_guard::{ensure_private_directory, replace_atomically};
use crate::media::media_types::MediaOperation;

pub(crate) const JOURNAL_NAME: &str = "journal-v1.dpapi";
#[cfg(test)]
pub(crate) const QUARANTINE_INFIX: &str = ".corrupt-";
#[cfg(not(test))]
const QUARANTINE_INFIX: &str = ".corrupt-";
#[cfg(test)]
pub(crate) const MAX_QUARANTINED_JOURNALS: usize = 3;
#[cfg(not(test))]
const MAX_QUARANTINED_JOURNALS: usize = 3;
pub(crate) const JOURNAL_HEADER: &[u8] = b"ERMO\x01\0\0\0";
#[cfg(test)]
pub(crate) const JOURNAL_ENTROPY: &[u8] = b"EgoistRelay/MediaJournal/v1";
#[cfg(not(test))]
const JOURNAL_ENTROPY: &[u8] = b"EgoistRelay/MediaJournal/v1";
const MAX_JOURNAL_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const MAX_ENCRYPTED_BYTES: usize = MAX_JOURNAL_BYTES + 64 * 1024;
pub(crate) const MAX_TERMINAL_OPERATIONS: usize = 500;
pub(crate) const MAX_ACTIVE_DOWNLOADS: usize = 64;
pub(crate) const MAX_RELAY_OPERATIONS: usize = 9;
pub(crate) const JOURNAL_DEBOUNCE: Duration = Duration::from_millis(200);

static JOURNAL_FAILURE_HOOK: OnceLock<fn(&str)> = OnceLock::new();

pub(crate) fn register_failure_hook(handler: fn(&str)) {
  let _ = JOURNAL_FAILURE_HOOK.set(handler);
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Journal {
  version: u32,
  operations: Vec<MediaOperation>,
}

struct PendingJournal {
  directory: PathBuf,
  operations: Vec<MediaOperation>,
}

#[derive(Default)]
struct JournalQueue {
  pending: Option<PendingJournal>,
  worker_running: bool,
}

static JOURNAL_QUEUE: Mutex<JournalQueue> = Mutex::new(JournalQueue {
  pending: None,
  worker_running: false,
});
/// Сериализует записи на диск: одновременно пишет либо фоновый поток, либо `flush_journal`.
static JOURNAL_WRITE: Mutex<()> = Mutex::new(());

pub(crate) fn load_journal(
  directory: &Path,
  validate_op: fn(&MediaOperation) -> Result<(), String>,
) -> Result<Vec<MediaOperation>, String> {
  ensure_private_directory(directory)?;
  let path = directory.join(JOURNAL_NAME);
  let metadata = match fs::symlink_metadata(&path) {
    Ok(metadata) => metadata,
    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
      cleanup_journal_parts(directory);
      return Ok(Vec::new());
    }
    Err(_) => return Err("MEDIA_JOURNAL_UNAVAILABLE".into()),
  };
  if !metadata.is_file()
    || metadata.file_type().is_symlink()
    || metadata.len() as usize > MAX_ENCRYPTED_BYTES
  {
    return Err("MEDIA_JOURNAL_CORRUPT".into());
  }
  let encrypted = read_journal_bytes(&path)?;
  let mut plain = unprotect_data(&encrypted[JOURNAL_HEADER.len()..])?;
  let result = parse_verified_journal(&plain, validate_op);
  plain.fill(0);
  if result.is_ok() {
    cleanup_journal_parts(directory);
  }
  result
}

fn read_journal_bytes(path: &Path) -> Result<Vec<u8>, String> {
  let mut encrypted = Vec::new();
  File::open(path)
    .map_err(|_| "MEDIA_JOURNAL_UNAVAILABLE")?
    .take((MAX_ENCRYPTED_BYTES + 1) as u64)
    .read_to_end(&mut encrypted)
    .map_err(|_| "MEDIA_JOURNAL_UNAVAILABLE")?;
  if encrypted.len() > MAX_ENCRYPTED_BYTES || !encrypted.starts_with(JOURNAL_HEADER) {
    return Err("MEDIA_JOURNAL_CORRUPT".into());
  }
  Ok(encrypted)
}

fn parse_verified_journal(
  plain: &[u8],
  validate_op: fn(&MediaOperation) -> Result<(), String>,
) -> Result<Vec<MediaOperation>, String> {
  if plain.len() > MAX_JOURNAL_BYTES {
    return Err("MEDIA_JOURNAL_CORRUPT".into());
  }
  let journal: Journal = serde_json::from_slice(plain).map_err(|_| "MEDIA_JOURNAL_CORRUPT")?;
  if journal.version != 1
    || journal.operations.len()
      > MAX_TERMINAL_OPERATIONS + MAX_ACTIVE_DOWNLOADS + MAX_RELAY_OPERATIONS
  {
    return Err("MEDIA_JOURNAL_CORRUPT".into());
  }
  let mut unique = HashSet::new();
  for operation in &journal.operations {
    validate_op(operation).map_err(|_| "MEDIA_JOURNAL_CORRUPT")?;
    if operation.journal_warning.is_some() || !unique.insert(&operation.id) {
      return Err("MEDIA_JOURNAL_CORRUPT".into());
    }
  }
  Ok(journal.operations)
}

pub(crate) fn quarantine_journal(directory: &Path, now: u64) -> Result<(), String> {
  let source = directory.join(JOURNAL_NAME);
  let stamp = quarantined_journals(directory)
    .last()
    .map_or(now, |(newest, _)| now.max(newest.saturating_add(1)));
  let target = directory.join(format!("{JOURNAL_NAME}{QUARANTINE_INFIX}{stamp}"));
  if fs::symlink_metadata(&target).is_ok() {
    return Err("MEDIA_JOURNAL_UNAVAILABLE".into());
  }
  fs::rename(&source, &target).map_err(|_| "MEDIA_JOURNAL_UNAVAILABLE")?;
  let copies = quarantined_journals(directory);
  let excess = copies.len().saturating_sub(MAX_QUARANTINED_JOURNALS);
  for (_, path) in copies.into_iter().take(excess) {
    let _ = fs::remove_file(path);
  }
  Ok(())
}

fn quarantined_journals(directory: &Path) -> Vec<(u64, PathBuf)> {
  let Ok(entries) = fs::read_dir(directory) else {
    return Vec::new();
  };
  let prefix = format!("{JOURNAL_NAME}{QUARANTINE_INFIX}");
  let mut copies: Vec<(u64, PathBuf)> = entries
    .flatten()
    .filter_map(|entry| {
      let name = entry.file_name();
      let stamp = name.to_str()?.strip_prefix(prefix.as_str())?.parse().ok()?;
      let metadata = fs::symlink_metadata(entry.path()).ok()?;
      (metadata.is_file() && !metadata.file_type().is_symlink()).then(|| (stamp, entry.path()))
    })
    .collect();
  copies.sort();
  copies
}

fn cleanup_journal_parts(directory: &Path) {
  let Ok(entries) = fs::read_dir(directory) else {
    return;
  };
  for entry in entries.flatten() {
    let name = entry.file_name();
    let Some(name) = name.to_str() else {
      continue;
    };
    let Some(id) = name
      .strip_prefix("journal-")
      .and_then(|name| name.strip_suffix(".part"))
    else {
      continue;
    };
    if uuid::Uuid::parse_str(id)
      .ok()
      .map(|id| id.to_string())
      .as_deref()
      != Some(id)
    {
      continue;
    }
    let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
      continue;
    };
    if metadata.is_file() && !metadata.file_type().is_symlink() {
      let _ = fs::remove_file(entry.path());
    }
  }
}

pub(crate) fn queue_journal_write(
  directory: &Path,
  operations: &[MediaOperation],
) -> Result<(), String> {
  let start_worker = {
    let mut queue = JOURNAL_QUEUE.lock().map_err(|_| "MEDIA_JOURNAL_BUSY")?;
    queue.pending = Some(PendingJournal {
      directory: directory.to_path_buf(),
      operations: operations.to_vec(),
    });
    !std::mem::replace(&mut queue.worker_running, true)
  };
  if start_worker {
    let spawned = std::thread::Builder::new()
      .name("relay-media-journal".into())
      .spawn(|| {
        loop {
          std::thread::sleep(JOURNAL_DEBOUNCE);
          match write_pending_journal(true) {
            Some(Err(error)) => {
              if let Some(handler) = JOURNAL_FAILURE_HOOK.get() {
                handler(&error);
              }
            }
            Some(Ok(())) => {}
            None => return,
          }
        }
      });
    if spawned.is_err() {
      if let Ok(mut queue) = JOURNAL_QUEUE.lock() {
        queue.worker_running = false;
      }
      if let Some(result) = write_pending_journal(false) {
        result?;
      }
    }
  }
  Ok(())
}

pub(crate) fn persist_journal_through(
  directory: &Path,
  operations: &[MediaOperation],
) -> Result<(), String> {
  let _write = JOURNAL_WRITE.lock().unwrap_or_else(|poison| poison.into_inner());
  if let Ok(mut queue) = JOURNAL_QUEUE.lock() {
    queue.pending = None;
  }
  persist_journal(directory, operations)
}

fn write_pending_journal(finish_worker: bool) -> Option<Result<(), String>> {
  let _write = JOURNAL_WRITE.lock().unwrap_or_else(|poison| poison.into_inner());
  let pending = {
    let mut queue = JOURNAL_QUEUE.lock().unwrap_or_else(|poison| poison.into_inner());
    let pending = queue.pending.take();
    if pending.is_none() && finish_worker {
      queue.worker_running = false;
    }
    pending
  }?;
  Some(persist_journal(&pending.directory, &pending.operations))
}

pub(crate) fn flush_journal() {
  if let Some(Err(error)) = write_pending_journal(false) {
    log::warn!("[EgoistRelay] Media journal final write failed: {error}");
  }
}

pub(crate) fn persist_journal(
  directory: &Path,
  operations: &[MediaOperation],
) -> Result<(), String> {
  ensure_private_directory(directory)?;
  let mut persisted = operations.to_vec();
  for operation in &mut persisted {
    operation.progress = None;
    operation.journal_warning = None;
  }
  let mut plain = serde_json::to_vec(&Journal {
    version: 1,
    operations: persisted,
  })
  .map_err(|_| "MEDIA_JOURNAL_UNAVAILABLE")?;
  if plain.len() > MAX_JOURNAL_BYTES {
    plain.fill(0);
    return Err("MEDIA_JOURNAL_TOO_LARGE".into());
  }
  let encrypted = protect_data(&plain);
  plain.fill(0);
  let encrypted = encrypted?;
  if encrypted.len() + JOURNAL_HEADER.len() > MAX_ENCRYPTED_BYTES {
    return Err("MEDIA_JOURNAL_TOO_LARGE".into());
  }
  let temporary = directory.join(format!("journal-{}.part", uuid::Uuid::new_v4()));
  let target = directory.join(JOURNAL_NAME);
  let result = (|| {
    let mut file = OpenOptions::new()
      .create_new(true)
      .write(true)
      .open(&temporary)
      .map_err(|_| "MEDIA_JOURNAL_WRITE_FAILED")?;
    file
      .write_all(JOURNAL_HEADER)
      .and_then(|_| file.write_all(&encrypted))
      .and_then(|_| file.sync_all())
      .map_err(|_| "MEDIA_JOURNAL_WRITE_FAILED")?;
    drop(file);
    if let Ok(metadata) = fs::symlink_metadata(&target) {
      if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("MEDIA_JOURNAL_CORRUPT".into());
      }
    }
    replace_atomically(&temporary, &target)
  })();
  if result.is_err() {
    let _ = fs::remove_file(&temporary);
  }
  result
}

#[cfg(windows)]
fn protect_data(plain: &[u8]) -> Result<Vec<u8>, String> {
  if plain.is_empty() || plain.len() > MAX_ENCRYPTED_BYTES {
    return Err("MEDIA_JOURNAL_CORRUPT".into());
  }
  crate::platform::dpapi::protect_with_entropy(plain, JOURNAL_ENTROPY)
    .map_err(|code| journal_dpapi_error(&code, false))
}

#[cfg(windows)]
fn unprotect_data(encrypted: &[u8]) -> Result<Vec<u8>, String> {
  if encrypted.is_empty() || encrypted.len() > MAX_ENCRYPTED_BYTES {
    return Err("MEDIA_JOURNAL_CORRUPT".into());
  }
  crate::platform::dpapi::unprotect_with_entropy(encrypted, JOURNAL_ENTROPY)
    .map_err(|code| journal_dpapi_error(&code, true))
}

#[cfg(windows)]
fn journal_dpapi_error(code: &str, decrypt: bool) -> String {
  match code {
    "DPAPI_DECRYPT_FAILED" if decrypt => "MEDIA_JOURNAL_DECRYPT_FAILED",
    "DPAPI_PROTECT_FAILED" if !decrypt => "MEDIA_JOURNAL_PROTECT_FAILED",
    _ => "MEDIA_JOURNAL_CORRUPT",
  }
  .into()
}

#[cfg(not(windows))]
fn protect_data(_plain: &[u8]) -> Result<Vec<u8>, String> {
  Err("MEDIA_JOURNAL_WINDOWS_REQUIRED".into())
}

#[cfg(not(windows))]
fn unprotect_data(_encrypted: &[u8]) -> Result<Vec<u8>, String> {
  Err("MEDIA_JOURNAL_WINDOWS_REQUIRED".into())
}
