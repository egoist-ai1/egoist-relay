use std::{
  collections::{HashMap, HashSet},
  fs::{self},
  path::{Path, PathBuf},
  sync::{Mutex, OnceLock},
  time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Webview};

use crate::media::media_library;
use crate::media::media_operations_journal::{
  MAX_ACTIVE_DOWNLOADS, MAX_RELAY_OPERATIONS, MAX_TERMINAL_OPERATIONS,
  flush_journal as flush_journal_inner, load_journal, persist_journal, persist_journal_through,
  quarantine_journal, queue_journal_write, register_failure_hook,
};
#[cfg(test)]
use crate::media::media_operations_journal::{
  JOURNAL_DEBOUNCE, JOURNAL_ENTROPY, JOURNAL_HEADER, JOURNAL_NAME, MAX_ENCRYPTED_BYTES,
  MAX_QUARANTINED_JOURNALS, QUARANTINE_INFIX,
};
use crate::media::media_types::{
  MAX_MEDIA_ITEMS, MAX_SEND_ITEMS, MediaMetadata, MediaOperation, MediaOperationAction,
  MediaOperationFile, MediaOperationKind, MediaOperationMode, MediaOperationPatch,
  MediaOperationProgress, MediaOperationSend, MediaOperationService, MediaOperationStage,
  MediaOperationsSnapshot, NewMediaOperation, canonicalize_source_url, is_decimal,
  notify_cancel_detached_capture, parse_service, validate_source_url,
};
#[cfg(test)]
use crate::fs_guard::ensure_private_directory;
#[cfg(test)]
use std::fs::File;
use crate::fs_guard::{canonicalize_media_url, get_service_data_directory};

const EVENT_NAME: &str = "relay-media-operation";
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const MAX_SEND_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SEND_SET_BYTES: u64 = 128 * 1024 * 1024;
const MAX_STAGED_SEND_FILE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 1 << 50;
const RETENTION_MS: u64 = 30 * 24 * 60 * 60 * 1000;

static REGISTRY: OnceLock<Mutex<Option<Registry>>> = OnceLock::new();

pub(crate) fn now_ms() -> u64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|value| value.as_millis().min(u64::MAX as u128) as u64)
    .unwrap_or(1)
}

pub(crate) fn flush_journal() {
  flush_journal_inner();
}

struct Registry {
  directory: PathBuf,
  library: media_library::Library,
  operations: Vec<MediaOperation>,
  is_locked: bool,
  load_error: Option<String>,
  journal_notice: Option<String>,
  cancelled_downloads: Vec<String>,
  cancel_requested: HashSet<String>,
  progress_emitted_at: HashMap<String, Instant>,
  epoch: u64,
  /// Р В РІР‚вЂќР В Р’В°Р В РЎвЂ”Р В РЎвЂР РЋР С“Р РЋР Р‰ Р В Р’В¶Р РЋРЎвЂњР РЋР вЂљР В Р вЂ¦Р В Р’В°Р В Р’В»Р В Р’В° Р РЋРЎвЂњР РЋРІР‚В¦Р В РЎвЂўР В РўвЂР В РЎвЂР РЋРІР‚С™ Р В Р вЂ  Р РЋРІР‚С›Р В РЎвЂўР В Р вЂ¦Р В РЎвЂўР В Р вЂ Р РЋРІР‚в„–Р В РІвЂћвЂ“ Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР В РЎвЂќ Р РЋР С“ Р В РўвЂР В Р’ВµР В Р’В±Р В Р’В°Р РЋРЎвЂњР В Р вЂ¦Р РЋР С“Р В РЎвЂўР В РЎВ (Р В Р вЂ Р В РЎвЂќР В Р’В»Р РЋР вЂ№Р РЋРІР‚РЋР В Р’В°Р В Р’ВµР РЋРІР‚С™Р РЋР С“Р РЋР РЏ Р В Р вЂ  `initialize`).
  deferred: bool,
}

impl Registry {
  fn load(directory: PathBuf, now: u64) -> Self {
    let (mut operations, load_error, journal_notice) = match load_journal(&directory, validate_operation) {
      Ok(operations) => (operations, None, None),
      // An unreadable journal must not block every download: keep the file aside and start empty.
      Err(error) if matches!(error.as_str(), "MEDIA_JOURNAL_CORRUPT" | "MEDIA_JOURNAL_DECRYPT_FAILED") => {
        match quarantine_journal(&directory, now) {
          Ok(()) => (Vec::new(), None, Some(error)),
          Err(_) => (Vec::new(), Some(error), None),
        }
      }
      Err(error) => (Vec::new(), Some(error), None),
    };
    let mut library = media_library::Library::load(&directory);
    library.archive(&operations);
    let recovered = recover_operations(&mut operations, now);
    let retained = prune_operations(&mut operations, now);
    let mut registry = Self {
      directory,
      library,
      operations,
      is_locked: true,
      load_error,
      journal_notice,
      cancelled_downloads: Vec::new(),
      cancel_requested: HashSet::new(),
      progress_emitted_at: HashMap::new(),
      epoch: 0,
      deferred: false,
    };
    if registry.load_error.is_none() && (recovered || retained) {
      if let Err(error) = persist_journal(&registry.directory, &registry.operations) {
        registry.load_error = Some(error);
      }
    }
    registry
  }

  fn ensure_available(&self) -> Result<(), String> {
    self.load_error.clone().map_or(Ok(()), Err)
  }

  fn snapshot(&self) -> Result<MediaOperationsSnapshot, String> {
    self.ensure_available()?;
    Ok(MediaOperationsSnapshot {
      operations: if self.is_locked {
        Vec::new()
      } else {
        self.operations.clone()
      },
      is_locked: self.is_locked,
      epoch: self.epoch,
      journal_notice: self.journal_notice.clone(),
    })
  }

  fn ensure_unlocked(&self) -> Result<(), String> {
    self.ensure_available()?;
    if self.is_locked {
      return Err("MEDIA_JOURNAL_LOCKED".into());
    }
    Ok(())
  }

  fn set_locked(&mut self, is_locked: bool) -> Result<(), String> {
    let epoch = self
      .epoch
      .checked_add(1)
      .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
    self.is_locked = is_locked;
    self.epoch = epoch;
    Ok(())
  }

  fn commit(&mut self, mut operations: Vec<MediaOperation>, now: u64) -> Result<(), String> {
    self.ensure_available()?;
    prune_operations(&mut operations, now);
    for operation in &mut operations {
      operation.journal_warning = None;
    }
    for operation in &operations {
      validate_operation(operation)?;
    }
    let epoch = self
      .epoch
      .checked_add(1)
      .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
    if self.deferred && !persisted_state_changed(&self.operations, &operations) {
      // Р В Р’ВР В Р’В·Р В РЎВР В Р’ВµР В Р вЂ¦Р В РЎвЂР В Р’В»Р РЋР С“Р РЋР РЏ Р РЋРІР‚С™Р В РЎвЂўР В Р’В»Р РЋР Р‰Р В РЎвЂќР В РЎвЂў Р В РЎвЂ”Р РЋР вЂљР В РЎвЂўР В РЎвЂ“Р РЋР вЂљР В Р’ВµР РЋР С“Р РЋР С“/Р РЋР С“Р В Р’В»Р РЋРЎвЂњР В Р’В¶Р В Р’ВµР В Р’В±Р В Р вЂ¦Р РЋРІР‚в„–Р В Р’Вµ Р В РЎвЂ”Р В РЎвЂўР В Р’В»Р РЋР РЏ: Р В РўвЂР В Р’ВµР В Р’В±Р В Р’В°Р РЋРЎвЂњР В Р вЂ¦Р РЋР С“, Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В Р’ВµР РЋР вЂљР РЋР РЏ Р В РЎвЂ”Р В РЎвЂўР РЋР С“Р В Р’В»Р В Р’ВµР В РўвЂР В Р вЂ¦Р В Р’ВµР В РІвЂћвЂ“ Р В Р’В·Р В Р’В°Р В РЎвЂ”Р В РЎвЂР РЋР С“Р В РЎвЂ Р В Р’В±Р В Р’ВµР В Р’В·Р В Р вЂ Р РЋР вЂљР В Р’ВµР В РўвЂР В Р вЂ¦Р В Р’В°
      queue_journal_write(&self.directory, &operations)?;
    } else if self.deferred {
      // Р В Р Р‹Р В РЎВР В Р’ВµР В Р вЂ¦Р В Р’В° Р РЋР С“Р РЋРІР‚С™Р В Р’В°Р В РўвЂР В РЎвЂР В РЎвЂ, Р В Р вЂ¦Р В РЎвЂўР В Р вЂ Р В Р’В°Р РЋР РЏ Р В РЎвЂР В Р’В»Р В РЎвЂ Р РЋРЎвЂњР В РўвЂР В Р’В°Р В Р’В»Р РЋРІР‚ВР В Р вЂ¦Р В Р вЂ¦Р В Р’В°Р РЋР РЏ Р В РЎвЂўР В РЎвЂ”Р В Р’ВµР РЋР вЂљР В Р’В°Р РЋРІР‚В Р В РЎвЂР РЋР РЏ: Р В РЎвЂ”Р В РЎвЂР РЋРІвЂљВ¬Р В Р’ВµР В РЎВ Р РЋР С“Р РЋР вЂљР В Р’В°Р В Р’В·Р РЋРЎвЂњ, Р РЋРІР‚РЋР РЋРІР‚С™Р В РЎвЂўР В Р’В±Р РЋРІР‚в„– Р В РЎвЂќР РЋР вЂљР В Р’В°Р РЋРІвЂљВ¬ Р В Р вЂ¦Р В Р’Вµ Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В Р’ВµР РЋР вЂљР РЋР РЏР В Р’В» Р РЋР С“Р В РЎвЂўР РЋР С“Р РЋРІР‚С™Р В РЎвЂўР РЋР РЏР В Р вЂ¦Р В РЎвЂР В Р’Вµ
      persist_journal_through(&self.directory, &operations)?;
    } else {
      persist_journal(&self.directory, &operations)?;
    }
    self.operations = operations;
    self.epoch = epoch;
    let retained: HashSet<_> = self
      .operations
      .iter()
      .map(|operation| operation.id.clone())
      .collect();
    self.cancel_requested.retain(|id| retained.contains(id));
    self.cancelled_downloads.retain(|id| retained.contains(id));
    self.progress_emitted_at.retain(|id, _| {
      self
        .operations
        .iter()
        .any(|operation| operation.id == *id && !operation.stage.is_terminal())
    });
    Ok(())
  }

  fn register(&mut self, input: NewMediaOperation, now: u64, internal: bool) -> Result<(), String> {
    self.ensure_available()?;
    if !internal && input.kind == MediaOperationKind::Send {
      self.ensure_unlocked()?;
    }
    if self
      .operations
      .iter()
      .any(|operation| operation.id == input.id)
    {
      return Err("MEDIA_OPERATION_EXISTS".into());
    }
    let active = self
      .operations
      .iter()
      .filter(|operation| !operation.stage.is_terminal());
    let count = if input.kind == MediaOperationKind::Download {
      active
        .filter(|operation| operation.kind == MediaOperationKind::Download)
        .count()
    } else {
      active
        .filter(|operation| operation.kind != MediaOperationKind::Download)
        .count()
    };
    if count
      >= if input.kind == MediaOperationKind::Download {
        MAX_ACTIVE_DOWNLOADS
      } else {
        MAX_RELAY_OPERATIONS
      }
    {
      return Err("MEDIA_QUEUE_FULL".into());
    }
    let source_url = input
      .source_url
      .as_deref()
      .map(|value| canonicalize_source_url(input.service, value))
      .transpose()?;
    let operation = MediaOperation {
      id: input.id,
      attempt: 1,
      revision: 1,
      kind: input.kind,
      service: input.service,
      source_url,
      stage: MediaOperationStage::Queued,
      created_at: now,
      updated_at: now,
      completed_at: None,
      file_name: input.file_name,
      item_count: input.item_count,
      mode: input.mode,
      files: Vec::new(),
      media: Vec::new(),
      send: input.send,
      error: None,
      journal_warning: None,
      progress: None,
    };
    validate_operation(&operation)?;
    if operation
      .send
      .as_ref()
      .is_some_and(|send| send.confirmed != 0)
    {
      return Err("MEDIA_INPUT_DENIED".into());
    }
    let mut operations = self.operations.clone();
    operations.push(operation);
    self.commit(operations, now)
  }

  fn commit_known_result(
    &mut self,
    mut operations: Vec<MediaOperation>,
    id: &str,
    now: u64,
  ) -> Result<(), String> {
    for operation in &operations {
      validate_operation(operation)?;
    }
    if let Some(operation) = operations.iter().find(|operation| operation.id == id && !operation.files.is_empty()) {
      self.library.archive(std::slice::from_ref(operation));
    }
    let result = self.commit(operations.clone(), now);
    if let Err(error) = &result {
      find_operation_mut(&mut operations, id)?.journal_warning = Some(error.clone());
      self.operations = operations;
      self.epoch = self
        .epoch
        .checked_add(1)
        .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
    }
    result
  }

  fn update(
    &mut self,
    id: &str,
    attempt: u32,
    revision: u64,
    patch: MediaOperationPatch,
    now: u64,
  ) -> Result<bool, String> {
    self.ensure_available()?;
    let mut operations = self.operations.clone();
    let operation = find_operation_mut(&mut operations, id)?;
    if operation.attempt != attempt || operation.revision != revision {
      return Err("MEDIA_OPERATION_STALE".into());
    }
    let is_persistent = patch.stage.is_some()
      || patch.error.is_some()
      || patch.confirmed.is_some()
      || patch.total.is_some()
      || patch.random_ids.is_some()
      || patch.fingerprints.is_some()
      || patch.source_url.is_some()
      || patch.file_name.is_some()
      || patch.media.is_some();
    if let Some(stage) = patch.stage {
      if stage == MediaOperationStage::Sending && self.is_locked {
        return Err("MEDIA_JOURNAL_LOCKED".into());
      }
      if !can_transition(operation.stage, stage) {
        return Err("MEDIA_STAGE_DENIED".into());
      }
      if stage != operation.stage {
        operation.stage = stage;
        operation.progress = None;
        if matches!(
          stage,
          MediaOperationStage::Queued
            | MediaOperationStage::Resolving
            | MediaOperationStage::Completed
        ) {
          operation.error = None;
        }
      }
    }
    if let Some(progress) = patch.progress {
      operation.progress = Some(progress);
    }
    if let Some(error) = patch.error {
      operation.error = Some(error);
    }
    if let Some(source_url) = patch.source_url {
      let source_url = canonicalize_source_url(operation.service, &source_url)?;
      if operation
        .source_url
        .as_ref()
        .is_some_and(|current| current != &source_url)
      {
        return Err("MEDIA_INPUT_DENIED".into());
      }
      operation.source_url = Some(source_url);
    }
    if let Some(file_name) = patch.file_name {
      if operation
        .file_name
        .as_ref()
        .is_some_and(|current| current != &file_name)
      {
        return Err("MEDIA_INPUT_DENIED".into());
      }
      operation.file_name = Some(file_name);
    }
    if let Some(media) = patch.media {
      if operation.kind != MediaOperationKind::Send
        || !matches!(
          operation.stage,
          MediaOperationStage::Queued
            | MediaOperationStage::Resolving
            | MediaOperationStage::Downloading
            | MediaOperationStage::Writing
            | MediaOperationStage::Preparing
        )
      {
        return Err("MEDIA_INPUT_DENIED".into());
      }
      operation.media = media;
    }
    let modifies_send = patch.confirmed.is_some()
      || patch.total.is_some()
      || patch.random_ids.is_some()
      || patch.fingerprints.is_some();
    if modifies_send {
      let send = operation.send.as_mut().ok_or("MEDIA_INPUT_DENIED")?;
      if let Some(total) = patch.total {
        if send.total != total
          && (send.confirmed > 0
            || matches!(
              operation.stage,
              MediaOperationStage::Sending | MediaOperationStage::Cancelling
            ))
        {
          return Err("MEDIA_SOURCE_CHANGED".into());
        }
        send.total = total;
      }
      if let Some(confirmed) = patch.confirmed {
        if confirmed < send.confirmed {
          return Err("MEDIA_CONFIRMATION_DENIED".into());
        }
        send.confirmed = confirmed;
      }
      if let Some(random_ids) = patch.random_ids {
        if !send.random_ids.is_empty() && send.random_ids != random_ids {
          return Err("MEDIA_SOURCE_CHANGED".into());
        }
        send.random_ids = random_ids;
      }
      if let Some(fingerprints) = patch.fingerprints {
        if !send.fingerprints.is_empty() && send.fingerprints != fingerprints {
          return Err("MEDIA_SOURCE_CHANGED".into());
        }
        send.fingerprints = fingerprints;
      }
    }
    if operation.stage.is_terminal() {
      operation.completed_at = Some(
        operation
          .completed_at
          .unwrap_or(now.max(operation.updated_at)),
      );
      operation.progress = None;
    }
    if is_persistent {
      operation.revision = operation
        .revision
        .checked_add(1)
        .ok_or("MEDIA_INPUT_DENIED")?;
      operation.updated_at = now.max(operation.updated_at);
    }
    validate_operation(operation)?;
    if is_persistent {
      if operation.stage.is_terminal() {
        self.commit_known_result(operations, id, now)?;
      } else {
        self.commit(operations, now)?;
      }
    } else {
      self.operations = operations;
      self.epoch = self
        .epoch
        .checked_add(1)
        .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
    }
    Ok(is_persistent)
  }

  fn cancel(&mut self, id: &str, now: u64) -> Result<(), String> {
    self.ensure_unlocked()?;
    let mut operations = self.operations.clone();
    let operation = find_operation_mut(&mut operations, id)?;
    if operation.stage.is_terminal() {
      return Err("MEDIA_OPERATION_FINISHED".into());
    }
    let is_download = operation.kind == MediaOperationKind::Download;
    operation.stage = if operation.stage == MediaOperationStage::Queued {
      MediaOperationStage::Cancelled
    } else {
      MediaOperationStage::Cancelling
    };
    operation.progress = None;
    operation.revision = operation
      .revision
      .checked_add(1)
      .ok_or("MEDIA_INPUT_DENIED")?;
    operation.updated_at = now.max(operation.updated_at);
    if operation.stage.is_terminal() {
      operation.completed_at = Some(operation.updated_at);
    }
    self.cancel_requested.insert(id.to_string());
    if is_download && !self.cancelled_downloads.iter().any(|current| current == id) {
      self.cancelled_downloads.push(id.to_string());
    }
    self.commit_known_result(operations, id, now)
  }

  fn retry(&mut self, id: &str, account_id: Option<&str>, now: u64) -> Result<(), String> {
    self.ensure_unlocked()?;
    let mut operations = self.operations.clone();
    let operation = find_operation_mut(&mut operations, id)?;
    if operation.stage == MediaOperationStage::Uncertain {
      return Err("MEDIA_OUTCOME_UNCERTAIN".into());
    }
    if !matches!(
      operation.stage,
      MediaOperationStage::Failed
        | MediaOperationStage::Cancelled
        | MediaOperationStage::Interrupted
    ) {
      return Err("MEDIA_STAGE_DENIED".into());
    }
    if let Some(send) = &operation.send {
      if account_id != Some(send.account_id.as_str()) {
        return Err("MEDIA_ACCOUNT_CHANGED".into());
      }
    }
    if operation.kind == MediaOperationKind::Download && operation.source_url.is_none() {
      return Err("MEDIA_RETRY_FROM_SOURCE".into());
    }
    let active_count = self
      .operations
      .iter()
      .filter(|item| !item.stage.is_terminal() && item.kind != MediaOperationKind::Download)
      .count();
    if operation.kind != MediaOperationKind::Download && active_count >= MAX_RELAY_OPERATIONS {
      return Err("MEDIA_QUEUE_FULL".into());
    }
    operation.attempt = operation
      .attempt
      .checked_add(1)
      .ok_or("MEDIA_INPUT_DENIED")?;
    operation.revision = operation
      .revision
      .checked_add(1)
      .ok_or("MEDIA_INPUT_DENIED")?;
    operation.stage = MediaOperationStage::Queued;
    operation.completed_at = None;
    operation.progress = None;
    operation.error = None;
    operation.updated_at = now.max(operation.updated_at);
    self.commit(operations, now)?;
    self.cancel_requested.remove(id);
    self.progress_emitted_at.remove(id);
    Ok(())
  }

  fn remove(&mut self, id: Option<&str>, now: u64) -> Result<(), String> {
    self.ensure_unlocked()?;
    if let Some(id) = id {
      let operation = self
        .operations
        .iter()
        .find(|item| item.id == id)
        .ok_or("MEDIA_OPERATION_NOT_FOUND")?;
      if !operation.stage.is_terminal() {
        return Err("MEDIA_OPERATION_ACTIVE".into());
      }
    }
    self.library.archive(&self.operations);
    let operations = self
      .operations
      .iter()
      .filter(|operation| {
        if let Some(id) = id {
          operation.id != id
        } else {
          !operation.stage.is_terminal()
        }
      })
      .cloned()
      .collect();
    self.commit(operations, now)
  }

  fn register_file(&mut self, id: &str, file: MediaOperationFile, now: u64) -> Result<(), String> {
    self.ensure_available()?;
    validate_file(&file)?;
    let mut operations = self.operations.clone();
    let operation = find_operation_mut(&mut operations, id)?;
    if operation.stage.is_terminal() {
      return Err("MEDIA_OPERATION_FINISHED".into());
    }
    if operation.files.iter().any(|item| item.path == file.path) {
      return Ok(());
    }
    if operation.files.len() >= MAX_MEDIA_ITEMS {
      return Err("MEDIA_BATCH_TOO_LARGE".into());
    }
    if operation.file_name.is_none() {
      operation.file_name = Some(file.file_name.clone());
    }
    operation.files.push(file);
    operation.revision = operation
      .revision
      .checked_add(1)
      .ok_or("MEDIA_INPUT_DENIED")?;
    operation.updated_at = now.max(operation.updated_at);
    validate_operation(operation)?;
    self.commit_known_result(operations, id, now)
  }

  fn should_emit_progress(&mut self, id: &str) -> bool {
    let now = Instant::now();
    if self
      .progress_emitted_at
      .get(id)
      .is_some_and(|previous| now.duration_since(*previous) < PROGRESS_INTERVAL)
    {
      return false;
    }
    self.progress_emitted_at.insert(id.to_string(), now);
    true
  }

  fn enable_deferred(&mut self) {
    self.deferred = true;
  }

  fn prune_and_commit(&mut self, now: u64) -> Result<(), String> {
    let mut operations = self.operations.clone();
    if prune_operations(&mut operations, now) {
      self.commit(operations, now)?;
    }
    Ok(())
  }

  fn archive_and_snapshot_library(&mut self) -> media_library::Snapshot {
    if !self.is_locked {
      self.library.archive(&self.operations);
    }
    self.library.snapshot(self.is_locked)
  }

  fn library_save_link(&mut self, source_url: Option<&str>, now: u64) -> Result<(), String> {
    self.ensure_unlocked()?;
    self
      .library
      .save_link(source_url.ok_or("MEDIA_SOURCE_DENIED")?, now)
  }

  fn library_remove(&mut self, id: &str) -> Result<(), String> {
    self.ensure_unlocked()?;
    self.library.remove(id)
  }

  fn library_inspected_path(&self, id: &str) -> Result<PathBuf, String> {
    self.ensure_unlocked()?;
    let file = self.library.file(id)?;
    let inspected = inspect_saved_file(&file.path, &file.file_name, &file.mime_type, file.size)?;
    if inspected.path != file.path {
      return Err("MEDIA_FILE_MISSING".into());
    }
    Ok(inspected.path)
  }

  fn completed_telegram_downloads(&self) -> Result<HashSet<String>, String> {
    self.ensure_unlocked()?;
    Ok(
      self
        .operations
        .iter()
        .filter(|entry| {
          entry.kind == MediaOperationKind::Download
            && entry.service == MediaOperationService::Telegram
            && entry.stage == MediaOperationStage::Completed
            && !entry.files.is_empty()
        })
        .map(|entry| entry.id.clone())
        .collect(),
    )
  }

  fn operation_revision(&self, id: &str) -> Result<MediaOperationRevision, String> {
    self.ensure_available()?;
    let operation = self
      .operations
      .iter()
      .find(|operation| operation.id == id)
      .ok_or("MEDIA_OPERATION_NOT_FOUND")?;
    Ok(MediaOperationRevision {
      attempt: operation.attempt,
      revision: operation.revision,
      stage: operation.stage,
    })
  }

  fn registered_path(&self, id: &str, index: usize) -> Result<PathBuf, String> {
    let operation = self
      .operations
      .iter()
      .find(|operation| operation.id == id)
      .ok_or("MEDIA_OPERATION_NOT_FOUND")?;
    let file = operation.files.get(index).ok_or("MEDIA_FILE_MISSING")?;
    let inspected = inspect_saved_file(&file.path, &file.file_name, &file.mime_type, file.size)?;
    if inspected.path != file.path {
      return Err("MEDIA_FILE_MISSING".into());
    }
    Ok(inspected.path)
  }

  fn update_action(&mut self, id: &str, attempt: u32, revision: u64, patch: MediaOperationPatch, now: u64) -> (bool, Option<String>) {
    let epoch = self.epoch;
    match self.update(id, attempt, revision, patch, now) {
      Ok(persistent) => (persistent || self.should_emit_progress(id), None),
      Err(error) => (self.epoch != epoch, Some(error)),
    }
  }

  fn cancel_action(&mut self, id: &str, now: u64) -> (Option<String>, Option<String>, Option<String>) {
    let error = self.cancel(id, now).err();
    if self.cancelled_downloads.iter().any(|item| item == id) {
      (Some(id.to_string()), None, error)
    } else if self.cancel_requested.contains(id) {
      (None, Some(id.to_string()), error)
    } else {
      (None, None, error)
    }
  }

  fn start_download_op(&mut self, id: &str, now: u64) -> Result<(), String> {
    let operation = self
      .operations
      .iter()
      .find(|operation| operation.id == id)
      .ok_or("MEDIA_OPERATION_NOT_FOUND")?;
    if operation.kind != MediaOperationKind::Download {
      return Err("MEDIA_STAGE_DENIED".into());
    }
    let (attempt, revision) = (operation.attempt, operation.revision);
    self.update(
      id,
      attempt,
      revision,
      MediaOperationPatch {
        stage: Some(MediaOperationStage::Downloading),
        ..Default::default()
      },
      now,
    )?;
    Ok(())
  }

  fn update_download_progress_op(
    &mut self,
    id: &str,
    progress: MediaOperationProgress,
  ) -> Result<bool, String> {
    let operation = self
      .operations
      .iter_mut()
      .find(|operation| operation.id == id)
      .ok_or("MEDIA_OPERATION_NOT_FOUND")?;
    if operation.kind != MediaOperationKind::Download || operation.stage.is_terminal() {
      return Err("MEDIA_STAGE_DENIED".into());
    }
    operation.progress = Some(progress);
    self.epoch = self
      .epoch
      .checked_add(1)
      .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
    Ok(self.should_emit_progress(id))
  }

  fn finish_download_op(
    &mut self,
    id: &str,
    file: Option<MediaOperationFile>,
    now: u64,
  ) -> Result<bool, String> {
    let mut operations = self.operations.clone();
    let operation = find_operation_mut(&mut operations, id)?;
    if operation.kind != MediaOperationKind::Download {
      return Err("MEDIA_STAGE_DENIED".into());
    }
    if operation.stage.is_terminal() {
      return Ok(false);
    }
    if let Some(file) = file {
      operation.file_name = Some(file.file_name.clone());
      operation.files = vec![file];
      operation.stage = MediaOperationStage::Completed;
      operation.error = None;
    } else if self.cancel_requested.contains(id) {
      operation.stage = MediaOperationStage::Cancelled;
      operation.error = None;
    } else {
      operation.stage = MediaOperationStage::Failed;
      operation.error = Some("MEDIA_DOWNLOAD_FAILED".into());
    }
    operation.progress = None;
    operation.updated_at = now.max(operation.updated_at);
    operation.completed_at = Some(operation.updated_at);
    operation.revision = operation
      .revision
      .checked_add(1)
      .ok_or("MEDIA_INPUT_DENIED")?;
    let updated_at = operation.updated_at;
    self.commit_known_result(operations, id, updated_at)?;
    self.cancel_requested.remove(id);
    self.progress_emitted_at.remove(id);
    Ok(true)
  }

  fn drain_cancelled_into(&mut self, out: &mut Vec<String>) {
    out.append(&mut self.cancelled_downloads);
  }

  fn has_cancel_request(&self, id: &str) -> bool {
    self.cancel_requested.contains(id)
  }

  fn restore_social_source(&self, operation_id: &str) -> Result<(String, String, Option<usize>), String> {
    self.ensure_unlocked()?;
    let operation = self
      .operations
      .iter()
      .find(|operation| operation.id == operation_id)
      .ok_or("MEDIA_OPERATION_NOT_FOUND")?;
    if operation.stage != MediaOperationStage::Queued
      || operation.kind == MediaOperationKind::Download
    {
      return Err("MEDIA_STAGE_DENIED".into());
    }
    let service = match operation.service {
      MediaOperationService::X => "x",
      MediaOperationService::Instagram => "instagram",
      MediaOperationService::Telegram => return Err("MEDIA_SOURCE_DENIED".into()),
    };
    let source = operation.source_url.clone().ok_or("MEDIA_SOURCE_DENIED")?;
    validate_source_url(operation.service, &source)?;
    Ok((service.to_string(), source, operation.item_count))
  }

  fn authorize_social_stage(&self, operation_id: &str) -> Result<(), String> {
    self.ensure_unlocked()?;
    let operation = self
      .operations
      .iter()
      .find(|operation| operation.id == operation_id)
      .ok_or("MEDIA_OPERATION_NOT_FOUND")?;
    if self.cancel_requested.contains(operation_id) {
      return Err("MEDIA_CANCELLED".into());
    }
    if operation.kind != MediaOperationKind::Send
      || operation.service != MediaOperationService::X
      || operation.mode != Some(MediaOperationMode::File)
      || operation.stage != MediaOperationStage::Preparing
      || operation.send.as_ref().is_none_or(|send| send.peer_id.is_empty())
    {
      return Err("MEDIA_STAGE_DENIED".into());
    }
    Ok(())
  }

  fn operation_source(&self, operation_id: &str) -> Result<(String, String), String> {
    self.ensure_unlocked()?;
    let operation = self
      .operations
      .iter()
      .find(|operation| operation.id == operation_id)
      .ok_or("MEDIA_OPERATION_NOT_FOUND")?;
    let service = match operation.service {
      MediaOperationService::X => "x",
      MediaOperationService::Instagram => "instagram",
      MediaOperationService::Telegram => "telegram",
    };
    let source = operation.source_url.clone().ok_or("MEDIA_SOURCE_DENIED")?;
    validate_source_url(operation.service, &source)?;
    Ok((service.to_string(), source))
  }

  fn bind_social_capture(&self, operation_id: &str, service: &str, url: &str) -> Result<(), String> {
    self.ensure_available()?;
    let operation = self
      .operations
      .iter()
      .find(|operation| operation.id == operation_id)
      .ok_or("MEDIA_OPERATION_NOT_FOUND")?;
    if operation.kind == MediaOperationKind::Send {
      self.ensure_unlocked()?;
    }
    if operation.stage != MediaOperationStage::Queued
      || operation.kind == MediaOperationKind::Download
      || operation.service != parse_service(service)?
    {
      return Err("MEDIA_SOURCE_DENIED".into());
    }
    validate_source_url(operation.service, url)?;
    let expected = operation
      .source_url
      .as_deref()
      .ok_or("MEDIA_SOURCE_DENIED")?;
    if canonicalize_media_url(expected)? != canonicalize_media_url(url)? {
      return Err("MEDIA_SOURCE_DENIED".into());
    }
    Ok(())
  }

  fn mark_journal_failure(&mut self, error: &str) {
    for operation in &mut self.operations {
      operation.journal_warning = Some(error.to_string());
    }
    self.epoch = self.epoch.saturating_add(1);
  }
}

fn report_journal_failure(error: &str) {
  let Some(lock) = REGISTRY.get() else {
    return;
  };
  let Ok(mut guard) = lock.lock() else {
    return;
  };
  if let Some(registry) = guard.as_mut() {
    registry.mark_journal_failure(error);
  }
}

pub(crate) fn initialize(app: &AppHandle) -> Result<(), String> {
  register_failure_hook(report_journal_failure);
  let directory = get_service_data_directory(app, "media-operations")?;
  let mut registry = REGISTRY
    .get_or_init(|| Mutex::new(None))
    .lock()
    .map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  if registry.is_none() {
    let mut loaded = Registry::load(directory, now_ms());
    loaded.enable_deferred();
    *registry = Some(loaded);
  }
  registry
    .as_ref()
    .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?
    .ensure_available()
}

#[tauri::command(async)]
pub(crate) fn relay_media_operations_list(
  webview: Webview,
  app: AppHandle,
) -> Result<MediaOperationsSnapshot, String> {
  crate::shell_state::require_main(&webview)?;
  initialize(&app)?;
  let mut guard = REGISTRY
    .get()
    .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?
    .lock()
    .map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  let registry = guard.as_mut().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
  registry.prune_and_commit(now_ms())?;
  registry.snapshot()
}

#[tauri::command(async)]
pub(crate) fn relay_library_list(webview: Webview, app: AppHandle) -> Result<media_library::Snapshot, String> {
  crate::shell_state::require_main(&webview)?;
  initialize(&app)?;
  let mut guard = REGISTRY.get().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?.lock().map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  let registry = guard.as_mut().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
  Ok(registry.archive_and_snapshot_library())
}

#[tauri::command(async)]
pub(crate) fn relay_library_action(
  webview: Webview,
  app: AppHandle,
  id: Option<String>,
  source_url: Option<String>,
  action: media_library::Action,
) -> Result<(), String> {
  crate::shell_state::require_main(&webview)?;
  initialize(&app)?;
  let mut guard = REGISTRY.get().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?.lock().map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  let registry = guard.as_mut().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
  if matches!(action, media_library::Action::SaveLink) {
    return registry.library_save_link(source_url.as_deref(), now_ms());
  }
  let id = id.ok_or("MEDIA_INPUT_DENIED")?;
  if matches!(action, media_library::Action::Remove) {
    return registry.library_remove(&id);
  }
  let path = registry.library_inspected_path(&id)?;
  drop(guard);
  open_registered_path(&path, matches!(action, media_library::Action::Reveal))
}

pub(crate) fn completed_downloads_for_recovery(app: &AppHandle) -> Result<HashSet<String>, String> {
  initialize(app)?;
  let guard = REGISTRY.get().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?.lock().map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  let registry = guard.as_ref().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
  registry.completed_telegram_downloads()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MediaOperationRevision {
  attempt: u32,
  revision: u64,
  stage: MediaOperationStage,
}

#[tauri::command(async)]
pub(crate) fn relay_media_operation_revision(
  webview: Webview,
  app: AppHandle,
  id: String,
) -> Result<MediaOperationRevision, String> {
  crate::shell_state::require_main(&webview)?;
  initialize(&app)?;
  let guard = REGISTRY
    .get()
    .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?
    .lock()
    .map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  let registry = guard.as_ref().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
  registry.operation_revision(&id)
}

#[tauri::command(async)]
pub(crate) fn relay_media_operation_action(
  webview: Webview,
  app: AppHandle,
  action: MediaOperationAction,
) -> Result<MediaOperationsSnapshot, String> {
  crate::shell_state::require_main(&webview)?;
  initialize(&app)?;
  let mut registry_guard = REGISTRY
    .get()
    .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?
    .lock()
    .map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  let registry = registry_guard.as_mut().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
  let now = now_ms();
  let mut should_emit = true;
  let mut open_path = None;
  let mut copy_path = None;
  let mut cancel_id = None;
  let mut cancel_social_id = None;
  let mut action_error = None;
  match action {
    MediaOperationAction::Register { operation } => registry.register(operation, now, false)?,
    MediaOperationAction::Update {
      id,
      attempt,
      revision,
      patch,
    } => {
      (should_emit, action_error) = registry.update_action(&id, attempt, revision, patch, now);
    }
    MediaOperationAction::Cancel { id } => {
      (cancel_id, cancel_social_id, action_error) = registry.cancel_action(&id, now);
    }
    MediaOperationAction::Retry { id, account_id } => {
      registry.retry(&id, account_id.as_deref(), now)?
    }
    MediaOperationAction::Remove { id } => registry.remove(Some(&id), now)?,
    MediaOperationAction::Clear => registry.remove(None, now)?,
    MediaOperationAction::Lock { is_locked } => registry.set_locked(is_locked)?,
    MediaOperationAction::Open { id, index } => {
      registry.ensure_unlocked()?;
      open_path = Some((
        registry.registered_path(&id, index.unwrap_or(0))?,
        false,
      ));
      should_emit = false;
    }
    MediaOperationAction::CopyFile { id, index } => {
      registry.ensure_unlocked()?;
      copy_path = Some(registry.registered_path(&id, index.unwrap_or(0))?);
      should_emit = false;
    }
    MediaOperationAction::Reveal { id, index } => {
      registry.ensure_unlocked()?;
      open_path = Some((
        registry.registered_path(&id, index.unwrap_or(0))?,
        true,
      ));
      should_emit = false;
    }
  }
  let snapshot = registry.snapshot()?;
  drop(registry_guard);
  if let Some(id) = cancel_social_id {
    notify_cancel_detached_capture(&id);
  }
  if let Some(path) = copy_path {
    copy_registered_path(&webview.window(), &path)?;
  }
  if let Some((path, reveal)) = open_path {
    open_registered_path(&path, reveal)?;
  }
  if should_emit {
    emit_snapshot(&app, &snapshot);
  }
  if let Some(id) = cancel_id {
    let _ = app.emit(
      "relay-media-cancel-download",
      serde_json::json!({ "operationId": id }),
    );
  }
  if let Some(error) = action_error {
    return Err(error);
  }
  Ok(snapshot)
}

#[cfg(windows)]
pub(crate) fn copy_registered_file(
  app: &AppHandle,
  window: &tauri::Window,
  id: &str,
  index: usize,
) -> Result<(), String> {
  initialize(app)?;
  let guard = REGISTRY
    .get()
    .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?
    .lock()
    .map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  let registry = guard.as_ref().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
  registry.ensure_unlocked()?;
  let path = registry.registered_path(id, index)?;
  drop(guard);
  copy_registered_path(window, &path)
}

#[cfg(windows)]
fn copy_registered_path(window: &tauri::Window, path: &Path) -> Result<(), String> {
  if crate::platform::workspace_privacy::is_locked() {
    return Err("MEDIA_JOURNAL_LOCKED".into());
  }
  let hwnd = window.hwnd().map_err(|_| "MEDIA_CLIPBOARD_UNAVAILABLE")?;
  crate::platform::windows_file_clipboard::copy_file(hwnd.0, path).map_err(String::from)
}

#[cfg(not(windows))]
fn copy_registered_path(_window: &tauri::Window, _path: &Path) -> Result<(), String> {
  Err("MEDIA_JOURNAL_WINDOWS_REQUIRED".into())
}

pub(crate) fn record_saved_file(
  app: &AppHandle,
  operation_id: &str,
  path: &Path,
  file_name: &str,
  mime_type: &str,
  size: u64,
) -> Result<(), String> {
  let file = inspect_saved_file(path, file_name, mime_type, size)?;
  record_verified_file(app, operation_id, file)
}

pub(crate) fn record_saved_file_with_dimensions(
  app: &AppHandle,
  operation_id: &str,
  path: &Path,
  file_name: &str,
  mime_type: &str,
  size: u64,
  width: Option<u32>,
  height: Option<u32>,
) -> Result<(), String> {
  if width.is_none() && height.is_none() {
    return record_saved_file(app, operation_id, path, file_name, mime_type, size);
  }
  let mut file = inspect_saved_file(path, file_name, mime_type, size)?;
  file.width = width;
  file.height = height;
  validate_file(&file)?;
  record_verified_file(app, operation_id, file)
}

fn record_verified_file(
  app: &AppHandle,
  operation_id: &str,
  file: MediaOperationFile,
) -> Result<(), String> {
  initialize(app)?;
  let mut guard = REGISTRY
    .get()
    .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?
    .lock()
    .map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  let registry = guard.as_mut().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
  let result = registry.register_file(operation_id, file, now_ms());
  let snapshot = registry.snapshot()?;
  drop(guard);
  emit_snapshot(app, &snapshot);
  result
}

pub(crate) fn register_download(
  app: &AppHandle,
  service: &str,
  source_url: Option<&str>,
  file_name: &str,
) -> Result<String, String> {
  let service = parse_service(service)?;
  let id = uuid::Uuid::new_v4().to_string();
  let source_url = source_url
    .filter(|value| validate_source_url(service, value).is_ok())
    .map(str::to_string);
  initialize(app)?;
  let snapshot = {
    let mut guard = REGISTRY
      .get()
      .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?
      .lock()
      .map_err(|_| "MEDIA_JOURNAL_BUSY")?;
    let registry = guard.as_mut().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
    registry.register(
      NewMediaOperation {
        id: id.clone(),
        kind: MediaOperationKind::Download,
        service,
        source_url,
        file_name: Some(file_name.to_string()),
        item_count: None,
        mode: None,
        send: None,
      },
      now_ms(),
      true,
    )?;
    registry.snapshot()?
  };
  emit_snapshot(app, &snapshot);
  Ok(id)
}

pub(crate) fn start_download(app: &AppHandle, id: &str) -> Result<(), String> {
  initialize(app)?;
  let mut guard = REGISTRY
    .get()
    .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?
    .lock()
    .map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  let registry = guard.as_mut().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
  registry.start_download_op(id, now_ms())?;
  let snapshot = registry.snapshot()?;
  drop(guard);
  emit_snapshot(app, &snapshot);
  Ok(())
}

pub(crate) fn update_download_progress(
  app: &AppHandle,
  id: &str,
  loaded: u64,
  total: Option<u64>,
) -> Result<(), String> {
  initialize(app)?;
  let progress = MediaOperationProgress {
    loaded,
    total: total.filter(|value| *value > 0),
    index: None,
    count: None,
  };
  validate_progress(&progress)?;
  let mut guard = REGISTRY
    .get()
    .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?
    .lock()
    .map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  let registry = guard.as_mut().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
  let should_emit = registry.update_download_progress_op(id, progress)?;
  let snapshot = registry.snapshot()?;
  drop(guard);
  if should_emit {
    emit_snapshot(app, &snapshot);
  }
  Ok(())
}

pub(crate) fn finish_download(
  app: &AppHandle,
  id: &str,
  path: Option<&Path>,
  success: bool,
) -> Result<(), String> {
  initialize(app)?;
  let file = if success {
    let path = path.ok_or("MEDIA_FILE_MISSING")?;
    let file_name = path
      .file_name()
      .ok_or("MEDIA_FILE_MISSING")?
      .to_string_lossy()
      .into_owned();
    let size = fs::metadata(path).map_err(|_| "MEDIA_FILE_MISSING")?.len();
    Some(inspect_saved_file(
      path,
      &file_name,
      "application/octet-stream",
      size,
    )?)
  } else {
    None
  };
  let mut guard = REGISTRY
    .get()
    .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?
    .lock()
    .map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  let registry = guard.as_mut().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
  let result = registry.finish_download_op(id, file, now_ms());
  if matches!(result, Ok(false)) {
    return Ok(());
  }
  let snapshot = registry.snapshot()?;
  drop(guard);
  emit_snapshot(app, &snapshot);
  result.map(|_| ())
}

pub(crate) fn take_cancelled_downloads() -> Vec<String> {
  let Some(lock) = REGISTRY.get() else {
    return Vec::new();
  };
  let Ok(mut guard) = lock.lock() else {
    return Vec::new();
  };
  let mut ids = Vec::new();
  if let Some(registry) = guard.as_mut() {
    registry.drain_cancelled_into(&mut ids);
  }
  ids
}

pub(crate) fn is_cancel_requested(id: &str) -> bool {
  REGISTRY
    .get()
    .and_then(|lock| lock.lock().ok())
    .and_then(|guard| guard.as_ref().map(|registry| registry.has_cancel_request(id)))
    .unwrap_or(false)
}

pub(crate) fn restore_social_source(
  app: &AppHandle,
  operation_id: &str,
) -> Result<(String, String, Option<usize>), String> {
  initialize(app)?;
  let guard = REGISTRY
    .get()
    .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?
    .lock()
    .map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  let registry = guard.as_ref().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
  registry.restore_social_source(operation_id)
}

pub(crate) fn authorize_social_stage(app: &AppHandle, operation_id: &str) -> Result<(), String> {
  initialize(app)?;
  let guard = REGISTRY
    .get()
    .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?
    .lock()
    .map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  let registry = guard.as_ref().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
  registry.authorize_social_stage(operation_id)
}

pub(crate) fn operation_source(
  app: &AppHandle,
  operation_id: &str,
) -> Result<(String, String), String> {
  initialize(app)?;
  let guard = REGISTRY
    .get()
    .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?
    .lock()
    .map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  let registry = guard.as_ref().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
  registry.operation_source(operation_id)
}

pub(crate) fn bind_social_capture(
  app: &AppHandle,
  operation_id: &str,
  service: &str,
  url: &str,
) -> Result<(), String> {
  initialize(app)?;
  let guard = REGISTRY
    .get()
    .ok_or("MEDIA_JOURNAL_UNAVAILABLE")?
    .lock()
    .map_err(|_| "MEDIA_JOURNAL_BUSY")?;
  let registry = guard.as_ref().ok_or("MEDIA_JOURNAL_UNAVAILABLE")?;
  registry.bind_social_capture(operation_id, service, url)
}

fn emit_snapshot(app: &AppHandle, snapshot: &MediaOperationsSnapshot) {
  if let Err(error) = app.emit_to("main", EVENT_NAME, snapshot) {
    log::debug!("Media operation notification unavailable: {error}");
  }
}

fn find_operation_mut<'a>(
  operations: &'a mut [MediaOperation],
  id: &str,
) -> Result<&'a mut MediaOperation, String> {
  operations
    .iter_mut()
    .find(|operation| operation.id == id)
    .ok_or_else(|| "MEDIA_OPERATION_NOT_FOUND".into())
}

fn can_transition(from: MediaOperationStage, to: MediaOperationStage) -> bool {
  use MediaOperationStage::*;
  if from == to {
    return !from.is_terminal();
  }
  if to == Interrupted || to == Cancelled {
    return !from.is_terminal();
  }
  match from {
    Queued => matches!(
      to,
      Resolving | Downloading | Writing | Preparing | Sending | Cancelled | Failed
    ),
    Resolving => matches!(
      to,
      Downloading | Writing | Preparing | Sending | Failed | Cancelling
    ),
    Downloading => matches!(
      to,
      Writing | Preparing | Sending | Completed | Failed | Cancelling
    ),
    Writing => matches!(to, Downloading | Completed | Failed | Cancelling),
    Preparing => matches!(to, Downloading | Sending | Failed | Cancelling),
    Sending => matches!(to, Completed | Failed | Cancelling | Uncertain),
    Cancelling => matches!(to, Completed | Cancelled | Failed | Uncertain),
    Completed | Failed | Cancelled | Interrupted | Uncertain => false,
  }
}

fn recover_operations(operations: &mut [MediaOperation], now: u64) -> bool {
  let mut changed = false;
  for operation in operations {
    if operation.stage.is_terminal() {
      continue;
    }
    operation.stage = if operation.kind == MediaOperationKind::Send
      && matches!(
        operation.stage,
        MediaOperationStage::Sending | MediaOperationStage::Cancelling
      ) {
      MediaOperationStage::Uncertain
    } else {
      MediaOperationStage::Interrupted
    };
    operation.updated_at = now.max(operation.updated_at);
    operation.completed_at = Some(operation.updated_at);
    operation.revision = operation.revision.saturating_add(1);
    operation.progress = None;
    operation.error = Some(if operation.stage == MediaOperationStage::Uncertain {
      "MEDIA_OUTCOME_UNCERTAIN".into()
    } else {
      "MEDIA_OPERATION_INTERRUPTED".into()
    });
    changed = true;
  }
  changed
}

fn prune_operations(operations: &mut Vec<MediaOperation>, now: u64) -> bool {
  let previous = operations.len();
  let cutoff = now.saturating_sub(RETENTION_MS);
  operations.retain(|operation| {
    !operation.stage.is_terminal()
      || operation.completed_at.unwrap_or(operation.updated_at) >= cutoff
  });
  let mut terminal: Vec<_> = operations
    .iter()
    .filter(|operation| operation.stage.is_terminal())
    .map(|operation| (operation.id.clone(), operation.updated_at))
    .collect();
  terminal.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
  let retained: HashSet<_> = terminal
    .into_iter()
    .take(MAX_TERMINAL_OPERATIONS)
    .map(|(id, _)| id)
    .collect();
  operations.retain(|operation| !operation.stage.is_terminal() || retained.contains(&operation.id));
  operations.len() != previous
}

fn persisted_state_changed(old: &[MediaOperation], new: &[MediaOperation]) -> bool {
  old.len() != new.len()
    || new.iter().any(|operation| {
      !old.iter().any(|previous| {
        previous.id == operation.id
          && previous.stage == operation.stage
          && previous.attempt == operation.attempt
      })
    })
}

fn validate_operation(operation: &MediaOperation) -> Result<(), String> {
  if uuid::Uuid::parse_str(&operation.id)
    .ok()
    .map(|id| id.to_string())
    .as_deref()
    != Some(operation.id.as_str())
    || operation.attempt == 0
    || operation.revision == 0
    || operation.created_at == 0
    || operation.updated_at < operation.created_at
    || operation
      .completed_at
      .is_some_and(|value| value < operation.created_at)
    || operation.stage.is_terminal() != operation.completed_at.is_some()
    || operation.files.len() > MAX_MEDIA_ITEMS
    || operation
      .item_count
      .is_some_and(|count| count == 0 || count > MAX_MEDIA_ITEMS)
  {
    return Err("MEDIA_INPUT_DENIED".into());
  }
  if let Some(source_url) = &operation.source_url {
    validate_source_url(operation.service, source_url)?;
  }
  if let Some(file_name) = &operation.file_name {
    validate_file_name(file_name)?;
  }
  for error in operation
    .error
    .iter()
    .chain(operation.journal_warning.iter())
  {
    if error.is_empty()
      || error.len() > 96
      || !error.bytes().all(|character| {
        character.is_ascii_uppercase() || character.is_ascii_digit() || character == b'_'
      })
    {
      return Err("MEDIA_INPUT_DENIED".into());
    }
  }
  for file in &operation.files {
    validate_file(file)?;
  }
  if !operation.media.is_empty()
    && (operation.kind != MediaOperationKind::Send
      || operation.mode == Some(MediaOperationMode::Link))
  {
    return Err("MEDIA_INPUT_DENIED".into());
  }
  validate_media_metadata(&operation.media, operation.mode == Some(MediaOperationMode::File))?;
  if let Some(progress) = &operation.progress {
    validate_progress(progress)?;
  }
  match (&operation.send, operation.kind, operation.mode) {
    (Some(send), MediaOperationKind::Send, Some(_)) => validate_send(send)?,
    (None, MediaOperationKind::Save | MediaOperationKind::Download, None) => {}
    _ => return Err("MEDIA_INPUT_DENIED".into()),
  }
  if operation.kind == MediaOperationKind::Send
    && operation.mode == Some(MediaOperationMode::Link)
    && operation.source_url.is_none()
  {
    return Err("MEDIA_INPUT_DENIED".into());
  }
  if operation.stage == MediaOperationStage::Completed
    && operation
      .send
      .as_ref()
      .is_some_and(|send| send.confirmed != send.total)
  {
    return Err("MEDIA_CONFIRMATION_DENIED".into());
  }
  Ok(())
}

fn validate_send(send: &MediaOperationSend) -> Result<(), String> {
  if !is_decimal(&send.account_id, false)
    || !is_decimal(&send.peer_id, true)
    || send
      .thread_id
      .as_ref()
      .is_some_and(|value| !is_decimal(value, false))
    || send.recipient_name.is_empty()
    || send.recipient_name.len() > 512
    || send.recipient_name.chars().any(char::is_control)
    || send.total == 0
    || send.total > MAX_SEND_ITEMS
    || send.confirmed > send.total
    || !send.random_ids.is_empty() && send.random_ids.len() != send.total
    || !send.fingerprints.is_empty() && send.fingerprints.len() != send.total
  {
    return Err("MEDIA_INPUT_DENIED".into());
  }
  let mut unique = HashSet::new();
  for id in &send.random_ids {
    if id.is_empty()
      || id.len() > 21
      || (!id.starts_with('-') && id.parse::<u64>().is_err())
      || id.starts_with('-') && id.parse::<i64>().is_err()
      || id == "0"
      || !unique.insert(id)
    {
      return Err("MEDIA_INPUT_DENIED".into());
    }
  }
  if send.fingerprints.iter().any(|value| {
    value.len() != 64
      || !value
        .bytes()
        .all(|character| character.is_ascii_digit() || (b'a'..=b'f').contains(&character))
  }) {
    return Err("MEDIA_INPUT_DENIED".into());
  }
  Ok(())
}

fn validate_progress(progress: &MediaOperationProgress) -> Result<(), String> {
  if progress.loaded > MAX_FILE_BYTES
    || progress
      .total
      .is_some_and(|total| total == 0 || total > MAX_FILE_BYTES || progress.loaded > total)
    || progress
      .count
      .is_some_and(|count| count == 0 || count > MAX_SEND_ITEMS)
    || progress.index.is_some_and(|index| {
      index >= MAX_SEND_ITEMS || progress.count.is_some_and(|count| index >= count)
    })
  {
    return Err("MEDIA_INPUT_DENIED".into());
  }
  Ok(())
}

fn validate_file_name(value: &str) -> Result<(), String> {
  if value.is_empty()
    || value.len() > 1024
    || value == "."
    || value == ".."
    || value.ends_with(['.', ' '])
    || value.chars().any(|character| {
      character.is_control()
        || matches!(
          character,
          '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*'
        )
    })
  {
    return Err("MEDIA_INPUT_DENIED".into());
  }
  Ok(())
}

fn validate_media_metadata(media: &[MediaMetadata], is_file_mode: bool) -> Result<(), String> {
  if media.len() > MAX_MEDIA_ITEMS {
    return Err("MEDIA_INPUT_DENIED".into());
  }
  let mut total = 0_u64;
  let maximum_file = if is_file_mode {
    MAX_STAGED_SEND_FILE_BYTES
  } else {
    MAX_SEND_FILE_BYTES
  };
  for item in media {
    validate_file_name(&item.file_name)?;
    let parts = item.mime_type.split('/').collect::<Vec<_>>();
    if item.size == 0
      || item.size > maximum_file
      || item.mime_type.len() > 127
      || parts.len() != 2
      || parts.iter().any(|part| part.is_empty())
      || !item.mime_type.bytes().all(|character| {
        character.is_ascii_alphanumeric() || matches!(character, b'/' | b'+' | b'.' | b'-' | b'_')
      })
      || item.width.is_some() != item.height.is_some()
      || item
        .width
        .is_some_and(|value| value == 0 || value > 1_000_000)
      || item
        .height
        .is_some_and(|value| value == 0 || value > 1_000_000)
    {
      return Err("MEDIA_INPUT_DENIED".into());
    }
    total = total.checked_add(item.size).ok_or("MEDIA_INPUT_DENIED")?;
    if !is_file_mode && total > MAX_SEND_SET_BYTES {
      return Err("MEDIA_INPUT_DENIED".into());
    }
  }
  Ok(())
}

fn validate_file(file: &MediaOperationFile) -> Result<(), String> {
  validate_file_name(&file.file_name)?;
  if !file.path.is_absolute()
    || file.path.to_string_lossy().len() > 32768
    || file
      .path
      .file_name()
      .map(|name| name.to_string_lossy())
      .as_deref()
      != Some(file.file_name.as_str())
    || file.size > MAX_FILE_BYTES
    || file.mime_type.is_empty()
    || file.mime_type.len() > 127
    || !file.mime_type.bytes().all(|character| {
      character.is_ascii_alphanumeric() || matches!(character, b'/' | b'+' | b'.' | b'-' | b'_')
    })
    || file.width.is_some() != file.height.is_some()
    || file
      .width
      .is_some_and(|value| value == 0 || value > 1_000_000)
    || file
      .height
      .is_some_and(|value| value == 0 || value > 1_000_000)
  {
    return Err("MEDIA_INPUT_DENIED".into());
  }
  Ok(())
}

fn inspect_saved_file(
  path: &Path,
  file_name: &str,
  mime_type: &str,
  size: u64,
) -> Result<MediaOperationFile, String> {
  let metadata = fs::symlink_metadata(path).map_err(|_| "MEDIA_FILE_MISSING")?;
  if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() != size {
    return Err("MEDIA_FILE_MISSING".into());
  }
  let canonical = fs::canonicalize(path).map_err(|_| "MEDIA_FILE_MISSING")?;
  let file = MediaOperationFile {
    path: canonical,
    file_name: file_name.to_string(),
    mime_type: mime_type.to_string(),
    size,
    width: None,
    height: None,
  };
  validate_file(&file)?;
  Ok(file)
}

#[cfg(windows)]
fn open_registered_path(path: &Path, reveal: bool) -> Result<(), String> {
  windows_storage::open(path, reveal)
}

#[cfg(not(windows))]
fn open_registered_path(_path: &Path, _reveal: bool) -> Result<(), String> {
  Err("MEDIA_JOURNAL_WINDOWS_REQUIRED".into())
}

#[cfg(windows)]
mod windows_storage {
  use std::{ffi::c_void, os::windows::ffi::OsStrExt, path::Path, ptr};

  #[link(name = "Shell32")]
  unsafe extern "system" {
    fn ShellExecuteW(
      window: *const c_void,
      operation: *const u16,
      file: *const u16,
      arguments: *const u16,
      directory: *const u16,
      show: i32,
    ) -> *mut c_void;
    fn SHParseDisplayName(
      name: *const u16,
      binding: *const c_void,
      item: *mut *mut c_void,
      attributes: u32,
      resulting: *mut u32,
    ) -> i32;
    fn SHOpenFolderAndSelectItems(
      item: *const c_void,
      count: u32,
      children: *const *const c_void,
      flags: u32,
    ) -> i32;
  }
  #[link(name = "Ole32")]
  unsafe extern "system" {
    fn CoTaskMemFree(memory: *mut c_void);
  }

  pub(super) fn open(path: &Path, reveal: bool) -> Result<(), String> {
    let path = wide(path)?;
    if reveal {
      let mut item = ptr::null_mut();
      if unsafe { SHParseDisplayName(path.as_ptr(), ptr::null(), &mut item, 0, ptr::null_mut()) }
        < 0
        || item.is_null()
      {
        return Err("MEDIA_FILE_OPEN_FAILED".into());
      }
      let result = unsafe { SHOpenFolderAndSelectItems(item, 0, ptr::null(), 0) };
      unsafe { CoTaskMemFree(item); }
      if result < 0 {
        return Err("MEDIA_FILE_OPEN_FAILED".into());
      }
    } else {
      let operation: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
      if unsafe {
        ShellExecuteW(ptr::null(), operation.as_ptr(), path.as_ptr(), ptr::null(), ptr::null(), 1)
      } as isize
        <= 32
      {
        return Err("MEDIA_FILE_OPEN_FAILED".into());
      }
    }
    Ok(())
  }

  fn wide(path: &Path) -> Result<Vec<u16>, String> {
    let mut value: Vec<_> = path.as_os_str().encode_wide().collect();
    if value.contains(&0) {
      return Err("MEDIA_INPUT_DENIED".into());
    }
    value.push(0);
    Ok(value)
  }
}

#[cfg(test)]
#[path = "media_operations_tests.rs"]
mod tests;
