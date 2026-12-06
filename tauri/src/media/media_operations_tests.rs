use super::*;
use crate::media::media_types::{MediaMetadata, MediaOperationSend};

const NOW: u64 = 1_800_000_000_000;
const SOURCE: &str = "https://x.com/fixture/status/1234567890";

fn fixture_operation(stage: MediaOperationStage) -> MediaOperation {
  MediaOperation {
    id: uuid::Uuid::new_v4().to_string(),
    attempt: 1,
    revision: 1,
    kind: MediaOperationKind::Save,
    service: MediaOperationService::X,
    source_url: Some(SOURCE.into()),
    stage,
    created_at: NOW,
    updated_at: NOW,
    completed_at: stage.is_terminal().then_some(NOW),
    file_name: None,
    item_count: Some(1),
    mode: None,
    files: Vec::new(),
    media: Vec::new(),
    send: None,
    error: None,
    journal_warning: None,
    progress: None,
  }
}

fn fixture_input(kind: MediaOperationKind) -> NewMediaOperation {
  NewMediaOperation {
    id: uuid::Uuid::new_v4().to_string(),
    kind,
    service: MediaOperationService::X,
    source_url: Some(SOURCE.into()),
    file_name: None,
    item_count: Some(1),
    mode: (kind == MediaOperationKind::Send).then_some(MediaOperationMode::File),
    send: (kind == MediaOperationKind::Send).then(|| MediaOperationSend {
      account_id: "123".into(),
      peer_id: "-100456".into(),
      thread_id: None,
      recipient_name: "Fixture recipient".into(),
      confirmed: 0,
      total: 3,
      random_ids: vec!["101".into(), "102".into(), "103".into()],
      fingerprints: vec!["a".repeat(64), "b".repeat(64), "c".repeat(64)],
    }),
  }
}

fn fixture_media() -> MediaMetadata {
  MediaMetadata {
    file_name: "fixture.mp4".into(),
    mime_type: "video/mp4".into(),
    size: 1024,
    width: Some(1920),
    height: Some(1080),
  }
}

#[cfg(windows)]
fn native_directory() -> PathBuf {
  let root = std::env::var_os("EGOIST_RELAY_TEST_WORK")
    .or_else(|| std::env::var_os("EGOIST_RELAY_AUDIT_WORK"))
    .map(PathBuf::from)
    .expect("Native journal tests require EGOIST_RELAY_TEST_WORK or EGOIST_RELAY_AUDIT_WORK");
  assert!(root.is_absolute() && root.is_dir());
  root.join(format!("media-journal-{}", uuid::Uuid::new_v4()))
}

#[cfg(windows)]
fn unlocked_registry() -> Registry {
  let mut registry = Registry::load(native_directory(), NOW);
  registry.ensure_available().unwrap();
  registry.is_locked = false;
  registry
}

#[test]
#[cfg(windows)]
fn saved_file_catalog_survives_cleared_history() {
  let mut registry = unlocked_registry();
  let input = fixture_input(MediaOperationKind::Save);
  let id = input.id.clone();
  let path = registry.directory.join("fixture.mp4");
  fs::write(&path, b"saved video").unwrap();
  registry.register(input, NOW, false).unwrap();
  registry.register_file(&id, inspect_saved_file(&path, "fixture.mp4", "video/mp4", 11).unwrap(), NOW + 1).unwrap();
  let mut recovered = Registry::load(registry.directory.clone(), NOW + 2);
  recovered.set_locked(false).unwrap();
  recovered.remove(None, NOW + 3).unwrap();
  assert!(recovered.operations.is_empty());
  assert!(recovered.directory.join("library-v1.dpapi").is_file());
  let reopened = Registry::load(recovered.directory.clone(), NOW + 4);
  let entry_id = format!("{id}:0");
  let entry = reopened.library.file(&entry_id).unwrap();
  assert_eq!(entry.path, fs::canonicalize(&path).unwrap());
  let locked = serde_json::to_value(reopened.library.snapshot(true)).unwrap();
  assert_eq!(locked["entries"].as_array().unwrap().len(), 0);
  let encrypted = fs::read(recovered.directory.join("library-v1.dpapi")).unwrap();
  assert!(!encrypted.windows(b"fixture.mp4".len()).any(|part| part == b"fixture.mp4"));
  let mut library = reopened.library;
  library.remove(&entry_id).unwrap();
  library.archive(&registry.operations);
  assert!(library.file(&entry_id).is_err());
  assert!(path.is_file());
}

#[test]
fn recovery_preserves_confirmations_and_never_requeues_send() {
  let mut input = fixture_input(MediaOperationKind::Send);
  input.send.as_mut().unwrap().confirmed = 1;
  let mut send = fixture_operation(MediaOperationStage::Sending);
  send.kind = MediaOperationKind::Send;
  send.mode = input.mode;
  send.send = input.send;
  let mut operations = vec![
    send,
    fixture_operation(MediaOperationStage::Downloading),
    fixture_operation(MediaOperationStage::Completed),
  ];
  assert!(recover_operations(&mut operations, NOW + 1));
  assert_eq!(operations[0].stage, MediaOperationStage::Uncertain);
  assert_eq!(operations[0].send.as_ref().unwrap().confirmed, 1);
  assert_eq!(
    operations[0].send.as_ref().unwrap().random_ids,
    ["101", "102", "103"]
  );
  assert_eq!(operations[1].stage, MediaOperationStage::Interrupted);
  assert_eq!(operations[2].revision, 1);
  for operation in operations {
    validate_operation(&operation).unwrap();
  }
}

#[test]
fn retention_caps_terminal_history_without_dropping_active_jobs() {
  let mut expired = fixture_operation(MediaOperationStage::Failed);
  expired.completed_at = Some(NOW);
  let active = fixture_operation(MediaOperationStage::Downloading);
  let active_id = active.id.clone();
  let mut operations = vec![expired, active];
  for index in 0..510 {
    let mut operation = fixture_operation(MediaOperationStage::Completed);
    operation.updated_at = NOW + RETENTION_MS + index;
    operation.completed_at = Some(operation.updated_at);
    operations.push(operation);
  }
  assert!(prune_operations(&mut operations, NOW + RETENTION_MS + 1));
  assert_eq!(
    operations
      .iter()
      .filter(|operation| operation.stage.is_terminal())
      .count(),
    500
  );
  assert!(operations.iter().any(|operation| operation.id == active_id));
  assert_eq!(operations.len(), 501);
}

#[test]
fn transitions_reject_terminal_replay_and_allow_safe_interruption() {
  assert!(can_transition(
    MediaOperationStage::Sending,
    MediaOperationStage::Interrupted
  ));
  assert!(can_transition(
    MediaOperationStage::Cancelling,
    MediaOperationStage::Completed
  ));
  assert!(!can_transition(
    MediaOperationStage::Uncertain,
    MediaOperationStage::Queued
  ));
  assert!(!can_transition(
    MediaOperationStage::Completed,
    MediaOperationStage::Completed
  ));
  assert!(!can_transition(
    MediaOperationStage::Queued,
    MediaOperationStage::Completed
  ));
}

#[test]
fn journal_accepts_post_sources_and_rejects_cdn_credentials_and_path_aliases() {
  validate_source_url(MediaOperationService::X, SOURCE).unwrap();
  validate_source_url(
    MediaOperationService::Instagram,
    "https://www.instagram.com/reel/AbCd123/",
  )
  .unwrap();
  validate_source_url(MediaOperationService::Telegram, "https://t.me/c/123456/78").unwrap();
  // Synthetic credentials test the real service origin without storing a credential URL literal.
  let mut credential_source = url::Url::parse(SOURCE).unwrap();
  credential_source.set_username("name").unwrap();
  credential_source.set_password(Some("password")).unwrap();
  for source in [
    "https://video.twimg.com/file.mp4",
    "https://x.com/fixture/status/1?token=secret",
    credential_source.as_str(),
    "http://x.com/fixture/status/1",
    "https://x.com/fixture/../fixture/status/1",
    "https://x.com//fixture/status/1",
    "https://x.com/fixture/status/%31",
    "https://x.com:8443/fixture/status/1",
  ] {
    assert!(
      validate_source_url(MediaOperationService::X, source).is_err(),
      "{source}"
    );
  }
}

#[test]
fn public_input_cannot_register_paths_blobs_or_change_recipient() {
  let input = serde_json::json!({
    "id": uuid::Uuid::new_v4().to_string(), "kind": "save", "service": "x",
    "files": [{"path": "C:\\arbitrary.exe"}],
  });
  assert!(serde_json::from_value::<NewMediaOperation>(input).is_err());
  assert!(
    serde_json::from_value::<MediaOperationPatch>(serde_json::json!({"peerId": "123"})).is_err()
  );
  assert!(
    serde_json::from_value::<MediaOperationAction>(
      serde_json::json!({"type": "open", "id": "123", "path": "C:\\arbitrary.exe"})
    )
    .is_err()
  );
  assert!(
    serde_json::from_value::<MediaOperationPatch>(serde_json::json!({"text": "private body"}))
      .is_err()
  );
}

#[test]
fn media_limit_is_independent_of_message_parts() {
  let mut send = fixture_input(MediaOperationKind::Send).send.unwrap();
  send.total = 12;
  send.random_ids = (1..=12).map(|index| index.to_string()).collect();
  send.fingerprints = vec!["a".repeat(64); 12];
  validate_send(&send).unwrap();
  send.confirmed = 13;
  assert_eq!(validate_send(&send).unwrap_err(), "MEDIA_INPUT_DENIED");
}

#[test]
fn send_metadata_obeys_file_set_and_dimension_limits() {
  let media = fixture_media();
  validate_media_metadata(&[media.clone()], false).unwrap();
  validate_media_metadata(&vec![media.clone(); MAX_MEDIA_ITEMS], false).unwrap();
  assert!(validate_media_metadata(&vec![media.clone(); MAX_MEDIA_ITEMS + 1], false).is_err());
  let mut large = media.clone();
  large.size = MAX_SEND_FILE_BYTES;
  validate_media_metadata(&[large.clone(), large.clone()], false).unwrap();
  assert!(validate_media_metadata(&[large.clone(), large.clone(), media.clone()], false).is_err());
  large.size += 1;
  assert!(validate_media_metadata(&[large.clone()], false).is_err());
  large.size = MAX_STAGED_SEND_FILE_BYTES;
  validate_media_metadata(&[large.clone(), large.clone()], true).unwrap();
  large.size += 1;
  assert!(validate_media_metadata(&[large], true).is_err());
  for (width, height) in [
    (Some(0), Some(1080)),
    (Some(1920), None),
    (None, Some(1080)),
    (Some(1_000_001), Some(1080)),
  ] {
    let mut invalid = media.clone();
    invalid.width = width;
    invalid.height = height;
    assert!(validate_media_metadata(&[invalid], false).is_err());
  }
  for value in [
    "",
    "video",
    "video/",
    "/mp4",
    "video/mp4/token",
    "video/mp4;token=secret",
  ] {
    let mut invalid = media.clone();
    invalid.mime_type = value.into();
    assert!(validate_media_metadata(&[invalid], false).is_err());
  }
  for value in [
    "https://cdn.invalid/secret.mp4",
    "C:\\private\\fixture.mp4",
    "../fixture.mp4",
  ] {
    let mut invalid = media.clone();
    invalid.file_name = value.into();
    assert!(validate_media_metadata(&[invalid], false).is_err());
  }
}

#[test]
fn send_metadata_contract_cannot_contain_paths_urls_or_private_content() {
  let safe = serde_json::to_value(fixture_media()).unwrap();
  for key in ["path", "url", "blobUrl", "text", "cookie", "token"] {
    let mut private = safe.clone();
    private[key] = serde_json::json!("private");
    assert!(
      serde_json::from_value::<MediaMetadata>(private).is_err(),
      "{key}"
    );
  }
  let mut old_record =
    serde_json::to_value(fixture_operation(MediaOperationStage::Completed)).unwrap();
  assert!(old_record.get("media").is_none());
  assert!(
    serde_json::from_value::<MediaOperation>(old_record.clone())
      .unwrap()
      .media
      .is_empty()
  );
  old_record["media"] = serde_json::json!([safe]);
  let invalid_save = serde_json::from_value::<MediaOperation>(old_record).unwrap();
  assert!(validate_operation(&invalid_save).is_err());
}

#[test]
#[cfg(windows)]
fn file_mode_metadata_is_durable_before_send_and_frozen_during_send() {
  let mut registry = unlocked_registry();
  let input = fixture_input(MediaOperationKind::Send);
  let id = input.id.clone();
  assert_eq!(input.mode, Some(MediaOperationMode::File));
  registry.register(input, NOW, false).unwrap();
  assert!(registry.operations[0].media.is_empty());
  let media = fixture_media();
  registry
    .update(
      &id,
      1,
      1,
      MediaOperationPatch {
        stage: Some(MediaOperationStage::Preparing),
        media: Some(vec![media.clone()]),
        ..Default::default()
      },
      NOW + 1,
    )
    .unwrap();
  let stored = load_journal(&registry.directory, validate_operation).unwrap();
  assert_eq!(stored[0].mode, Some(MediaOperationMode::File));
  assert_eq!(stored[0].media, [media.clone()]);
  registry
    .update(
      &id,
      1,
      2,
      MediaOperationPatch {
        stage: Some(MediaOperationStage::Sending),
        ..Default::default()
      },
      NOW + 2,
    )
    .unwrap();
  assert_eq!(
    registry
      .update(
        &id,
        1,
        3,
        MediaOperationPatch {
          media: Some(Vec::new()),
          ..Default::default()
        },
        NOW + 3
      )
      .unwrap_err(),
    "MEDIA_INPUT_DENIED"
  );
  assert_eq!(registry.operations[0].revision, 3);
  assert_eq!(registry.operations[0].media, [media]);
  let mut link = registry.operations[0].clone();
  link.mode = Some(MediaOperationMode::Link);
  assert!(validate_operation(&link).is_err());
}

#[test]
fn progress_never_fabricates_percentage_or_accepts_invalid_dimensions() {
  validate_progress(&MediaOperationProgress {
    loaded: 42,
    total: None,
    index: Some(1),
    count: Some(3),
  })
  .unwrap();
  assert!(
    validate_progress(&MediaOperationProgress {
      loaded: 42,
      total: Some(20),
      index: None,
      count: None
    })
    .is_err()
  );
  let file = MediaOperationFile {
    path: std::env::current_dir().unwrap().join("fixture.png"),
    file_name: "fixture.png".into(),
    mime_type: "image/png".into(),
    size: 1,
    width: Some(3000),
    height: None,
  };
  assert!(validate_file(&file).is_err());
}

#[test]
#[cfg(windows)]
fn dpapi_round_trip_is_encrypted_and_integrity_checked() {
  let original = b"Fixture recipient and canonical source";
  let mut encrypted = crate::platform::dpapi::protect_with_entropy(original, JOURNAL_ENTROPY).unwrap();
  assert_ne!(encrypted, original);
  assert_eq!(crate::platform::dpapi::unprotect_with_entropy(&encrypted, JOURNAL_ENTROPY).unwrap(), original);
  let last = encrypted.len() - 1;
  encrypted[last] ^= 0x20;
  assert!(crate::platform::dpapi::unprotect_with_entropy(&encrypted, JOURNAL_ENTROPY).is_err());
}

#[test]
#[cfg(windows)]
fn deferred_journal_debounces_and_flushes_final_state() {
  let directory = native_directory();
  queue_journal_write(&directory, &[fixture_operation(MediaOperationStage::Queued)]).unwrap();
  let last = fixture_operation(MediaOperationStage::Completed);
  queue_journal_write(&directory, &[last.clone()]).unwrap();
  // Р вЂќР С• Р Т‘Р ВµР В±Р В°РЎС“Р Р…РЎРѓР В° Р Р…Р В° Р Т‘Р С‘РЎРѓР С”Р Вµ Р ВµРЎвЂ°РЎвЂ Р Р…Р С‘РЎвЂЎР ВµР С–Р С• Р Р…Р ВµРЎвЂљ.
  assert!(!directory.join(JOURNAL_NAME).exists());
  flush_journal();
  let loaded = load_journal(&directory, validate_operation).unwrap();
  assert_eq!(loaded.len(), 1);
  assert_eq!(loaded[0].stage, MediaOperationStage::Completed);
  // Р В¤Р С•Р Р…Р С•Р Р†РЎвЂ№Р в„– Р С—Р С•РЎвЂљР С•Р С” Р С—Р С•РЎРѓР В»Р Вµ flush Р Р…Р С‘РЎвЂЎР ВµР С–Р С• Р Р…Р Вµ Р С—Р ВµРЎР‚Р ВµР В·Р В°Р С—Р С‘РЎРѓРЎвЂ№Р Р†Р В°Р ВµРЎвЂљ РЎРѓРЎвЂљР В°РЎР‚РЎвЂ№Р С РЎРѓР Р…Р С‘Р СР С”Р С•Р С.
  std::thread::sleep(JOURNAL_DEBOUNCE * 3);
  assert_eq!(
    load_journal(&directory, validate_operation).unwrap()[0].stage,
    MediaOperationStage::Completed
  );
}

#[test]
#[cfg(windows)]
fn terminal_stage_is_written_through_without_flush() {
  let mut registry = Registry::load(native_directory(), NOW);
  registry.ensure_available().unwrap();
  registry.deferred = true;
  let directory = registry.directory.clone();
  let completed = fixture_operation(MediaOperationStage::Completed);
  registry.commit(vec![completed.clone()], NOW).unwrap();
  // Р В¤Р В°Р в„–Р В» РЎС“Р В¶Р Вµ РЎРѓР С•Р Т‘Р ВµРЎР‚Р В¶Р С‘РЎвЂљ РЎвЂљР ВµРЎР‚Р СР С‘Р Р…Р В°Р В»РЎРЉР Р…Р С•Р Вµ РЎРѓР С•РЎРѓРЎвЂљР С•РЎРЏР Р…Р С‘Р Вµ, flush_journal Р Р…Р Вµ Р Р†РЎвЂ№Р В·РЎвЂ№Р Р†Р В°Р В»РЎРѓРЎРЏ
  let loaded = load_journal(&directory, validate_operation).unwrap();
  assert_eq!(loaded.len(), 1);
  assert_eq!(loaded[0].stage, MediaOperationStage::Completed);
}

#[test]
fn progress_only_change_is_not_a_persisted_state_change() {
  let running = fixture_operation(MediaOperationStage::Downloading);
  let mut progressed = running.clone();
  progressed.updated_at += 1;
  assert!(!persisted_state_changed(&[running.clone()], &[progressed]));
  let mut finished = running.clone();
  finished.stage = MediaOperationStage::Completed;
  assert!(persisted_state_changed(&[running.clone()], &[finished]));
  assert!(persisted_state_changed(&[running], &[]));
}

#[test]
#[cfg(windows)]
fn journal_atomic_replace_ignores_partial_temporary_files() {
  let directory = native_directory();
  let first = fixture_operation(MediaOperationStage::Failed);
  persist_journal(&directory, &[first.clone()]).unwrap();
  fs::write(
    directory.join("journal-owned-incomplete.part"),
    b"incomplete",
  )
  .unwrap();
  assert_eq!(load_journal(&directory, validate_operation).unwrap()[0].id, first.id);
  let second = fixture_operation(MediaOperationStage::Completed);
  persist_journal(&directory, &[first, second.clone()]).unwrap();
  let loaded = load_journal(&directory, validate_operation).unwrap();
  assert_eq!(loaded.len(), 2);
  assert_eq!(loaded[1].id, second.id);
  let encrypted = fs::read(directory.join(JOURNAL_NAME)).unwrap();
  assert!(
    !encrypted
      .windows(SOURCE.len())
      .any(|bytes| bytes == SOURCE.as_bytes())
  );
}

#[test]
#[cfg(windows)]
fn corrupt_journal_is_quarantined_and_downloads_keep_working() {
  let directory = native_directory();
  ensure_private_directory(&directory).unwrap();
  let path = directory.join(JOURNAL_NAME);
  let damaged = b"damaged encrypted journal";
  fs::write(&path, damaged).unwrap();
  let mut registry = Registry::load(directory.clone(), NOW);
  registry.is_locked = false;
  let snapshot = registry.snapshot().unwrap();
  assert!(snapshot.operations.is_empty());
  assert_eq!(
    snapshot.journal_notice.as_deref(),
    Some("MEDIA_JOURNAL_CORRUPT")
  );
  assert!(!path.exists());
  let quarantined = directory.join(format!("{JOURNAL_NAME}{QUARANTINE_INFIX}{NOW}"));
  assert_eq!(fs::read(&quarantined).unwrap(), damaged);
  registry
    .register(fixture_input(MediaOperationKind::Download), NOW, true)
    .unwrap();
  let restored = Registry::load(directory, NOW + 1);
  assert!(restored.journal_notice.is_none());
  assert_eq!(restored.operations.len(), 1);
  assert_eq!(fs::read(&quarantined).unwrap(), damaged);
}

#[test]
#[cfg(windows)]
fn quarantine_keeps_only_the_newest_copies_and_never_overwrites() {
  let directory = native_directory();
  ensure_private_directory(&directory).unwrap();
  for index in 0..(MAX_QUARANTINED_JOURNALS as u64 + 2) {
    fs::write(directory.join(JOURNAL_NAME), format!("damaged-{index}")).unwrap();
    quarantine_journal(&directory, NOW).unwrap();
  }
  let mut copies: Vec<String> = fs::read_dir(&directory)
    .unwrap()
    .flatten()
    .map(|entry| entry.file_name().to_string_lossy().into_owned())
    .filter(|name| name.contains(QUARANTINE_INFIX))
    .collect();
  copies.sort();
  assert_eq!(copies.len(), MAX_QUARANTINED_JOURNALS);
  let newest = fs::read_to_string(directory.join(copies.last().unwrap())).unwrap();
  assert_eq!(newest, format!("damaged-{}", MAX_QUARANTINED_JOURNALS + 1));
  assert!(!directory.join(JOURNAL_NAME).exists());
}

#[test]
#[cfg(windows)]
fn oversized_journal_is_rejected_before_decryption() {
  let directory = native_directory();
  ensure_private_directory(&directory).unwrap();
  let file = File::create(directory.join(JOURNAL_NAME)).unwrap();
  file.set_len((MAX_ENCRYPTED_BYTES + 1) as u64).unwrap();
  assert_eq!(
    load_journal(&directory, validate_operation).unwrap_err(),
    "MEDIA_JOURNAL_CORRUPT"
  );
}

#[test]
#[cfg(windows)]
fn partial_send_retry_keeps_ids_and_rejects_old_attempt_and_account() {
  let mut registry = unlocked_registry();
  let input = fixture_input(MediaOperationKind::Send);
  let id = input.id.clone();
  registry.register(input, NOW, false).unwrap();
  registry
    .update(
      &id,
      1,
      1,
      MediaOperationPatch {
        stage: Some(MediaOperationStage::Sending),
        ..Default::default()
      },
      NOW + 1,
    )
    .unwrap();
  registry
    .update(
      &id,
      1,
      2,
      MediaOperationPatch {
        confirmed: Some(1),
        ..Default::default()
      },
      NOW + 2,
    )
    .unwrap();
  registry
    .update(
      &id,
      1,
      3,
      MediaOperationPatch {
        stage: Some(MediaOperationStage::Failed),
        ..Default::default()
      },
      NOW + 3,
    )
    .unwrap();
  assert_eq!(
    registry.retry(&id, Some("999"), NOW + 4).unwrap_err(),
    "MEDIA_ACCOUNT_CHANGED"
  );
  registry.retry(&id, Some("123"), NOW + 4).unwrap();
  let operation = &registry.operations[0];
  assert_eq!(operation.attempt, 2);
  assert_eq!(operation.send.as_ref().unwrap().confirmed, 1);
  assert_eq!(
    operation.send.as_ref().unwrap().random_ids,
    ["101", "102", "103"]
  );
  let revision = operation.revision;
  assert_eq!(
    registry
      .update(
        &id,
        1,
        revision,
        MediaOperationPatch {
          confirmed: Some(2),
          ..Default::default()
        },
        NOW + 5
      )
      .unwrap_err(),
    "MEDIA_OPERATION_STALE"
  );
  assert_eq!(
    registry
      .update(
        &id,
        2,
        revision,
        MediaOperationPatch {
          confirmed: Some(0),
          ..Default::default()
        },
        NOW + 5
      )
      .unwrap_err(),
    "MEDIA_CONFIRMATION_DENIED"
  );
  let restored = Registry::load(registry.directory.clone(), NOW + 6);
  assert_eq!(
    restored.operations[0].stage,
    MediaOperationStage::Interrupted
  );
  assert_eq!(restored.operations[0].send.as_ref().unwrap().confirmed, 1);
}

#[test]
#[cfg(windows)]
fn in_flight_restart_is_uncertain_and_cannot_be_retried() {
  let mut registry = unlocked_registry();
  let input = fixture_input(MediaOperationKind::Send);
  let id = input.id.clone();
  registry.register(input, NOW, false).unwrap();
  registry
    .update(
      &id,
      1,
      1,
      MediaOperationPatch {
        stage: Some(MediaOperationStage::Sending),
        ..Default::default()
      },
      NOW + 1,
    )
    .unwrap();
  let mut restored = Registry::load(registry.directory.clone(), NOW + 2);
  restored.is_locked = false;
  assert_eq!(restored.operations[0].stage, MediaOperationStage::Uncertain);
  assert_eq!(
    restored.retry(&id, Some("123"), NOW + 3).unwrap_err(),
    "MEDIA_OUTCOME_UNCERTAIN"
  );
}

#[test]
#[cfg(windows)]
fn lock_redacts_history_allows_ack_but_blocks_next_send() {
  let mut registry = unlocked_registry();
  let input = fixture_input(MediaOperationKind::Send);
  let id = input.id.clone();
  registry.register(input, NOW, false).unwrap();
  registry
    .update(
      &id,
      1,
      1,
      MediaOperationPatch {
        stage: Some(MediaOperationStage::Sending),
        ..Default::default()
      },
      NOW + 1,
    )
    .unwrap();
  registry.is_locked = true;
  assert!(registry.snapshot().unwrap().operations.is_empty());
  registry
    .update(
      &id,
      1,
      2,
      MediaOperationPatch {
        confirmed: Some(1),
        ..Default::default()
      },
      NOW + 2,
    )
    .unwrap();
  assert_eq!(
    registry
      .update(
        &id,
        1,
        3,
        MediaOperationPatch {
          stage: Some(MediaOperationStage::Sending),
          ..Default::default()
        },
        NOW + 3
      )
      .unwrap_err(),
    "MEDIA_JOURNAL_LOCKED"
  );
  assert!(
    registry
      .register(fixture_input(MediaOperationKind::Save), NOW, false)
      .is_ok()
  );
  assert_eq!(
    registry
      .register(fixture_input(MediaOperationKind::Send), NOW, false)
      .unwrap_err(),
    "MEDIA_JOURNAL_LOCKED"
  );
}

#[test]
#[cfg(windows)]
fn progress_is_transient_and_keeps_confirmation_revision_stable() {
  let mut registry = unlocked_registry();
  let input = fixture_input(MediaOperationKind::Save);
  let id = input.id.clone();
  registry.register(input, NOW, false).unwrap();
  let before = fs::read(registry.directory.join(JOURNAL_NAME)).unwrap();
  assert!(
    !registry
      .update(
        &id,
        1,
        1,
        MediaOperationPatch {
          progress: Some(MediaOperationProgress {
            loaded: 42,
            total: Some(100),
            index: Some(0),
            count: Some(1)
          }),
          ..Default::default()
        },
        NOW + 1
      )
      .unwrap()
  );
  assert_eq!(registry.operations[0].revision, 1);
  assert_eq!(
    fs::read(registry.directory.join(JOURNAL_NAME)).unwrap(),
    before
  );
  assert!(
    load_journal(&registry.directory, validate_operation).unwrap()[0]
      .progress
      .is_none()
  );
}

#[test]
#[cfg(windows)]
fn clear_removes_only_terminal_records_and_keeps_saved_files() {
  let mut registry = unlocked_registry();
  let input = fixture_input(MediaOperationKind::Save);
  let id = input.id.clone();
  registry.register(input, NOW, false).unwrap();
  let path = registry.directory.join("fixture.png");
  fs::write(&path, b"owned fixture bytes").unwrap();
  let file = inspect_saved_file(&path, "fixture.png", "image/png", 19).unwrap();
  registry.register_file(&id, file, NOW + 1).unwrap();
  registry
    .update(
      &id,
      1,
      2,
      MediaOperationPatch {
        stage: Some(MediaOperationStage::Writing),
        ..Default::default()
      },
      NOW + 2,
    )
    .unwrap();
  registry
    .update(
      &id,
      1,
      3,
      MediaOperationPatch {
        stage: Some(MediaOperationStage::Completed),
        ..Default::default()
      },
      NOW + 3,
    )
    .unwrap();
  registry
    .register(fixture_input(MediaOperationKind::Save), NOW + 4, false)
    .unwrap();
  registry.remove(None, NOW + 5).unwrap();
  assert_eq!(registry.operations.len(), 1);
  assert_eq!(registry.operations[0].stage, MediaOperationStage::Queued);
  assert_eq!(fs::read(&path).unwrap(), b"owned fixture bytes");
}

#[test]
#[cfg(windows)]
fn source_fingerprint_cannot_change_during_partial_send_retry() {
  let mut registry = unlocked_registry();
  let input = fixture_input(MediaOperationKind::Send);
  let id = input.id.clone();
  registry.register(input, NOW, false).unwrap();
  assert_eq!(
    registry
      .update(
        &id,
        1,
        1,
        MediaOperationPatch {
          fingerprints: Some(vec!["d".repeat(64); 3]),
          ..Default::default()
        },
        NOW + 1
      )
      .unwrap_err(),
    "MEDIA_SOURCE_CHANGED"
  );
  assert_eq!(registry.operations[0].revision, 1);
}

#[test]
#[cfg(windows)]
fn queued_download_start_failure_retains_failed_result_and_releases_quota() {
  let mut registry = unlocked_registry();
  let input = fixture_input(MediaOperationKind::Download);
  let id = input.id.clone();
  registry.register(input, NOW, true).unwrap();
  assert_eq!(registry.operations[0].stage, MediaOperationStage::Queued);
  assert_eq!(registry.operations[0].revision, 1);
  let mut operations = registry.operations.clone();
  for _ in 1..MAX_ACTIVE_DOWNLOADS {
    let mut operation = operations[0].clone();
    operation.id = uuid::Uuid::new_v4().to_string();
    operations.push(operation);
  }
  registry.commit(operations, NOW).unwrap();
  let next = fixture_input(MediaOperationKind::Download);
  assert_eq!(registry.register(next.clone(), NOW, true).unwrap_err(), "MEDIA_QUEUE_FULL");
  let original = registry.directory.clone();
  let before = fs::read(original.join(JOURNAL_NAME)).unwrap();
  let blocked = original.join("blocked-journal-location");
  fs::write(&blocked, b"file blocks directory creation").unwrap();
  registry.directory = blocked;
  let start_error = registry.update(
    &id, 1, 1,
    MediaOperationPatch { stage: Some(MediaOperationStage::Downloading), ..Default::default() },
    NOW + 1,
  ).unwrap_err();
  assert!(start_error.contains("JOURNAL"));
  assert_eq!(registry.operations[0].stage, MediaOperationStage::Queued);
  assert_eq!(registry.operations[0].revision, 1);
  let epoch = registry.epoch;
  assert!(registry.update(
    &id, 1, 1,
    MediaOperationPatch {
      stage: Some(MediaOperationStage::Failed), error: Some("MEDIA_DOWNLOAD_FAILED".into()),
      ..Default::default()
    },
    NOW + 2,
  ).is_err());
  let failed = &registry.operations[0];
  assert_eq!(failed.stage, MediaOperationStage::Failed);
  assert_eq!(failed.revision, 2);
  assert_eq!(failed.completed_at, Some(NOW + 2));
  assert_eq!(failed.error.as_deref(), Some("MEDIA_DOWNLOAD_FAILED"));
  assert!(failed.journal_warning.as_deref().is_some_and(|warning| warning.contains("JOURNAL")));
  assert!(registry.epoch > epoch);
  assert_eq!(registry.operations.iter().filter(|operation| !operation.stage.is_terminal()).count(), MAX_ACTIVE_DOWNLOADS - 1);
  assert_eq!(fs::read(original.join(JOURNAL_NAME)).unwrap(), before);
  registry.directory = original;
  registry.register(next, NOW + 3, true).unwrap();
  assert_eq!(registry.operations.iter().filter(|operation| !operation.stage.is_terminal()).count(), MAX_ACTIVE_DOWNLOADS);
  assert_eq!(registry.operations[0].stage, MediaOperationStage::Failed);
}

#[test]
#[cfg(windows)]
fn cancellation_stops_runtime_even_when_journal_cannot_write() {
  let mut registry = unlocked_registry();
  let input = fixture_input(MediaOperationKind::Download);
  let id = input.id.clone();
  registry.register(input, NOW, true).unwrap();
  registry
    .update(
      &id,
      1,
      1,
      MediaOperationPatch {
        stage: Some(MediaOperationStage::Downloading),
        ..Default::default()
      },
      NOW + 1,
    )
    .unwrap();
  let original = registry.directory.clone();
  let before = fs::read(original.join(JOURNAL_NAME)).unwrap();
  let blocked = original.join("blocked-journal-location");
  fs::write(&blocked, b"file blocks directory creation").unwrap();
  registry.directory = blocked;
  assert!(registry.cancel(&id, NOW + 2).is_err());
  assert!(registry.cancel_requested.contains(&id));
  assert_eq!(registry.cancelled_downloads, [id]);
  assert_eq!(
    registry.operations[0].stage,
    MediaOperationStage::Cancelling
  );
  assert_eq!(fs::read(original.join(JOURNAL_NAME)).unwrap(), before);
  assert!(can_transition(
    MediaOperationStage::Downloading,
    MediaOperationStage::Cancelled
  ));
}

#[test]
#[cfg(windows)]
fn trusted_file_stays_available_in_memory_after_persistence_failure() {
  let mut registry = unlocked_registry();
  let input = fixture_input(MediaOperationKind::Save);
  let id = input.id.clone();
  registry.register(input, NOW, false).unwrap();
  let original = registry.directory.clone();
  let path = original.join("fixture.png");
  fs::write(&path, b"owned fixture bytes").unwrap();
  let file = inspect_saved_file(&path, "fixture.png", "image/png", 19).unwrap();
  let before = fs::read(original.join(JOURNAL_NAME)).unwrap();
  let blocked = original.join("blocked-journal-location");
  fs::write(&blocked, b"file blocks directory creation").unwrap();
  registry.directory = blocked;
  let epoch = registry.epoch;
  assert!(registry.register_file(&id, file, NOW + 1).is_err());
  assert_eq!(registry.operations[0].files.len(), 1);
  assert!(registry.epoch > epoch);
  assert_eq!(
    registry.registered_path(&id, 0).unwrap(),
    fs::canonicalize(&path).unwrap()
  );
  assert_eq!(fs::read(original.join(JOURNAL_NAME)).unwrap(), before);
}

#[test]
#[cfg(windows)]
fn snapshot_epoch_orders_lock_progress_and_clear_events() {
  let mut registry = unlocked_registry();
  let input = fixture_input(MediaOperationKind::Save);
  let id = input.id.clone();
  registry.register(input, NOW, false).unwrap();
  let before = registry.snapshot().unwrap();
  registry
    .update(
      &id,
      1,
      1,
      MediaOperationPatch {
        progress: Some(MediaOperationProgress {
          loaded: 42,
          total: None,
          index: None,
          count: None,
        }),
        ..Default::default()
      },
      NOW + 1,
    )
    .unwrap();
  let progress = registry.snapshot().unwrap();
  registry.set_locked(true).unwrap();
  let locked = registry.snapshot().unwrap();
  assert!(before.epoch < progress.epoch && progress.epoch < locked.epoch);
  assert!(locked.is_locked && locked.operations.is_empty());
  registry.set_locked(false).unwrap();
  registry.cancel(&id, NOW + 2).unwrap();
  let cancelled = registry.snapshot().unwrap();
  registry.remove(None, NOW + 3).unwrap();
  assert!(registry.snapshot().unwrap().epoch > cancelled.epoch);
}

#[test]
fn provider_host_variants_normalize_to_one_canonical_post() {
  let expected = "https://x.com/i/status/1234567890";
  for value in [
    "https://www.x.com/fixture/status/1234567890",
    "https://www.twitter.com/fixture/status/1234567890",
    "https://mobile.twitter.com/fixture/status/1234567890",
  ] {
    assert_eq!(
      canonicalize_source_url(MediaOperationService::X, value).unwrap(),
      expected
    );
  }
  assert_eq!(
    canonicalize_source_url(
      MediaOperationService::Instagram,
      "https://instagram.com/reels/AbCd123/"
    )
    .unwrap(),
    "https://www.instagram.com/reel/AbCd123/"
  );
}

#[test]
#[cfg(windows)]
fn recovery_cleans_only_owned_journal_parts_after_valid_read() {
  let directory = native_directory();
  persist_journal(
    &directory,
    &[fixture_operation(MediaOperationStage::Completed)],
  )
  .unwrap();
  let owned = directory.join(format!("journal-{}.part", uuid::Uuid::new_v4()));
  let unrelated = directory.join("user-notes.part");
  fs::write(&owned, b"owned partial encrypted write").unwrap();
  fs::write(&unrelated, b"leave this file alone").unwrap();
  load_journal(&directory, validate_operation).unwrap();
  assert!(!owned.exists());
  assert!(unrelated.exists());
  fs::write(directory.join(JOURNAL_NAME), b"damaged journal").unwrap();
  fs::write(&owned, b"preserve recovery evidence").unwrap();
  assert!(load_journal(&directory, validate_operation).is_err());
  assert!(owned.exists());
}

#[test]
#[cfg(windows)]
fn terminal_result_is_kept_in_memory_but_failed_pre_send_never_advances() {
  let mut registry = unlocked_registry();
  let save = fixture_input(MediaOperationKind::Save);
  let save_id = save.id.clone();
  registry.register(save, NOW, false).unwrap();
  let original = registry.directory.clone();
  let path = original.join("fixture.png");
  fs::write(&path, b"owned fixture bytes").unwrap();
  registry
    .register_file(
      &save_id,
      inspect_saved_file(&path, "fixture.png", "image/png", 19).unwrap(),
      NOW + 1,
    )
    .unwrap();
  registry
    .update(
      &save_id,
      1,
      2,
      MediaOperationPatch {
        stage: Some(MediaOperationStage::Writing),
        ..Default::default()
      },
      NOW + 2,
    )
    .unwrap();
  let send = fixture_input(MediaOperationKind::Send);
  let send_id = send.id.clone();
  registry.register(send, NOW + 3, false).unwrap();
  let blocked = original.join("blocked-journal-location");
  fs::write(&blocked, b"file blocks directory creation").unwrap();
  registry.directory = blocked;
  assert!(
    registry
      .update(
        &send_id,
        1,
        1,
        MediaOperationPatch {
          stage: Some(MediaOperationStage::Sending),
          ..Default::default()
        },
        NOW + 4
      )
      .is_err()
  );
  assert_eq!(registry.operations[1].stage, MediaOperationStage::Queued);
  assert_eq!(registry.operations[1].revision, 1);
  assert!(
    registry
      .update(
        &save_id,
        1,
        3,
        MediaOperationPatch {
          stage: Some(MediaOperationStage::Completed),
          ..Default::default()
        },
        NOW + 5
      )
      .is_err()
  );
  assert_eq!(registry.operations[0].stage, MediaOperationStage::Completed);
  assert!(registry.operations[0].journal_warning.is_some());
  assert!(registry.operations[0].error.is_none());
  assert!(registry.registered_path(&save_id, 0).is_ok());
  registry.directory = original;
  registry
    .commit(registry.operations.clone(), NOW + 6)
    .unwrap();
  assert!(registry.operations[0].journal_warning.is_none());
  let encrypted = fs::read(registry.directory.join(JOURNAL_NAME)).unwrap();
  let plain = crate::platform::dpapi::unprotect_with_entropy(&encrypted[JOURNAL_HEADER.len()..], JOURNAL_ENTROPY).unwrap();
  assert!(!String::from_utf8(plain).unwrap().contains("journalWarning"));
}

#[test]
#[cfg(windows)]
fn dpapi_decryption_failure_quarantines_journal_and_preserves_recovery_parts() {
  let directory = native_directory();
  persist_journal(
    &directory,
    &[fixture_operation(MediaOperationStage::Completed)],
  )
  .unwrap();
  let path = directory.join(JOURNAL_NAME);
  let mut damaged = fs::read(&path).unwrap();
  let last = damaged.len() - 1;
  damaged[last] ^= 0x20;
  fs::write(&path, &damaged).unwrap();
  let owned = directory.join(format!("journal-{}.part", uuid::Uuid::new_v4()));
  fs::write(&owned, b"preserve recovery evidence").unwrap();
  let mut registry = Registry::load(directory.clone(), NOW);
  registry.is_locked = false;
  let snapshot = registry.snapshot().unwrap();
  assert_eq!(
    snapshot.journal_notice.as_deref(),
    Some("MEDIA_JOURNAL_DECRYPT_FAILED")
  );
  assert!(snapshot.operations.is_empty());
  let quarantined = directory.join(format!("{JOURNAL_NAME}{QUARANTINE_INFIX}{NOW}"));
  assert_eq!(fs::read(&quarantined).unwrap(), damaged);
  assert!(owned.exists());
  registry
    .register(fixture_input(MediaOperationKind::Save), NOW, false)
    .unwrap();
}
