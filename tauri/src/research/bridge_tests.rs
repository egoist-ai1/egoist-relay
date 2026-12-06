use super::*;

fn pending() -> Pending {
  Pending {
    nonce: "n".into(),
    method: "run".into(),
    provider: Some("telegram".into()),
    sticker_pack: false,
    sticker_profile_status: false,
    sticker_delete: false,
    deadline: Instant::now() + Duration::from_secs(10),
    cancelled: false,
    dispatched: false,
    binding: Some(("account-ref".into(), "epoch-1".into())),
    ready_bound: false,
    scoped: false,
    records: HashSet::new(),
    parts: HashMap::new(),
    media: HashMap::new(),
    total_bytes: 0,
    spool: None,
    spool_writer: None,
  }
}

#[test]
fn watchdog_waits_without_deadline_when_idle_or_only_cancelled_runs_remain() {
  assert_eq!(earliest_watchdog_deadline(None, std::iter::empty()), None);
  let mut cancelled = pending();
  cancelled.cancelled = true;
  cancelled.dispatched = true;
  assert_eq!(earliest_watchdog_deadline(None, [&cancelled].into_iter()), None);
}

#[test]
fn watchdog_prefers_the_earliest_lifecycle_or_pending_deadline() {
  let now = Instant::now();
  let mut request = pending();
  request.deadline = now + Duration::from_secs(5);
  let mut cancelled = pending();
  cancelled.deadline = now + Duration::from_secs(1);
  cancelled.cancelled = true;
  let requests = [&request, &cancelled];
  let startup_deadline = now + Duration::from_secs(3);
  assert_eq!(earliest_watchdog_deadline(Some(startup_deadline), requests.into_iter()), Some(startup_deadline));
  assert_eq!(earliest_watchdog_deadline(None, requests.into_iter()), Some(request.deadline));
  cancelled.method = "status".into();
  assert_eq!(
    earliest_watchdog_deadline(None, [&request, &cancelled].into_iter()),
    Some(cancelled.deadline),
  );
}
fn bound(kind: &str) -> Value {
  json!({"kind":kind,"accountRef":"account-ref","accountEpoch":"epoch-1"})
}
fn scoped() -> Pending {
  let mut pending = pending();
  let mut status = json!({"kind":"status","providers":[{"provider":"telegram","state":"ready","operations":["read"],"accountRef":"account-ref","accountEpoch":"epoch-1"}]});
  assert_eq!(validate_event(&mut pending, &mut status), Ok(false));
  assert_eq!(validate_event(&mut pending, &mut bound("scope")), Ok(false));
  pending
}
#[test]
fn records_require_ready_scope() {
  let mut pending = pending();
  assert_eq!(
    validate_event(&mut pending, &mut bound("scope")),
    Err("ACCOUNT_SCOPE_REQUIRED".into())
  );
  let mut event = bound("records");
  event["records"] = json!([{"id":"1","text":"hello"}]);
  assert_eq!(
    validate_event(&mut pending, &mut event),
    Err("ACCOUNT_SCOPE_REQUIRED".into())
  );
}
#[test]
fn drift_rejected_before_scope() {
  let mut pending = pending();
  let mut event = json!({"kind":"status","providers":[{"provider":"telegram","state":"ready","accountRef":"other-account","accountEpoch":"epoch-2"}]});
  assert_eq!(
    validate_event(&mut pending, &mut event),
    Err("STALE_ACCOUNT".into())
  );
}
#[test]
fn complete_ordered_text_and_media() {
  let mut pending = scoped();
  for (index, final_part) in [(0, false), (1, true)] {
    let mut event = bound("records");
    event["records"] =
      json!([{"id":"1","textPart":{"index":index,"text":"long text","final":final_part}}]);
    assert_eq!(validate_event(&mut pending, &mut event), Ok(false));
  }
  let mut open = bound("media_open");
  open["mediaId"] = json!("m");
  open["fileName"] = json!("asset.bin");
  open["mimeType"] = json!("application/octet-stream");
  open["sourceUrl"] = json!("https://t.me/test/1");
  open["declaredBytes"] = json!(1);
  assert_eq!(validate_event(&mut pending, &mut open), Ok(false));
  let mut chunk = bound("media_chunk");
  chunk["mediaId"] = json!("m");
  chunk["sequence"] = json!(0);
  chunk["base64"] = json!("AA==");
  assert_eq!(validate_event(&mut pending, &mut chunk), Ok(false));
  let mut close = bound("media_close");
  close["mediaId"] = json!("m");
  close["totalBytes"] = json!(1);
  assert_eq!(validate_event(&mut pending, &mut close), Ok(false));
  let mut done = bound("done");
  done["outcome"] = json!("results");
  done["count"] = json!(1);
  done["coverage"] = json!({"complete":true});
  assert_eq!(validate_event(&mut pending, &mut done), Ok(true));
  assert_eq!(pending.records.len(), 1);
}
#[test]
fn incomplete_text_cannot_finish() {
  let mut pending = scoped();
  let mut event = bound("records");
  event["records"] = json!([{"id":"1","textPart":{"index":0,"text":"part","final":false}}]);
  assert_eq!(validate_event(&mut pending, &mut event), Ok(false));
  let mut done = bound("done");
  done["outcome"] = json!("results");
  done["count"] = json!(1);
  done["coverage"] = json!({});
  assert_eq!(
    validate_event(&mut pending, &mut done),
    Err("INCOMPLETE_STREAM".into())
  );
}
#[test]
fn text_replay_and_sequence_rejected() {
  let mut pending = scoped();
  let mut event = bound("records");
  event["records"] =
    json!([{"id":"1","textPart":{"index":1,"text":"out of order","final":true}}]);
  assert_eq!(
    validate_event(&mut pending, &mut event),
    Err("INVALID_RECORD_PART".into())
  );
}
#[test]
fn cancelled_errors_never_forward_raw_reason() {
  let mut pending = pending();
  let mut error = json!({"kind":"error","code":"CANCELLED","reason":"private raw exception"});
  assert_eq!(validate_event(&mut pending, &mut error), Ok(true));
  assert_eq!(error["reason"], json!("CANCELLED"));
  let mut error = json!({"kind":"error","code":"CANCELLED","reason":"private raw exception","completionUncertain":true});
  assert_eq!(validate_event(&mut pending, &mut error), Ok(true));
  assert_eq!(error["reason"], json!("cancelled_completion_uncertain"));
}
#[test]
fn status_strips_private_extra_fields() {
  let mut pending = pending();
  pending.method = "status".into();
  let mut event = json!({"kind":"status","providers":[{"provider":"telegram","state":"auth_required","reason":"raw page","userId":"secret","operations":["read"]}]});
  assert_eq!(validate_event(&mut pending, &mut event), Ok(true));
  assert!(event["providers"][0].get("userId").is_none());
  assert_eq!(event["providers"][0]["reason"], json!("AUTH_REQUIRED"));
}
#[test]
fn bounded_base64_and_inputs() {
  assert_eq!(decoded_size("AAAA"), Some(3));
  assert_eq!(decoded_size("A=AA"), None);
  assert_eq!(decoded_size(&"A".repeat(65540)), None);
  assert!(!valid_input(&json!({"nested":{"headers":{}}}), 0, &mut 0));
  assert!(!operation_allowed("x", "join_chat"));
  assert!(!operation_allowed("telegram", "publicPostsPaid"));
  assert!(operation_allowed("telegram", "join_chat"));
}
#[test]
fn done_count_matches_unique_type_and_id() {
  let mut pending = scoped();
  let mut records = bound("records");
  records["records"] = json!([{"type":"user","id":"1"},{"type":"channel","id":"1"}]);
  assert_eq!(validate_event(&mut pending, &mut records), Ok(false));
  let mut done = bound("done");
  done["coverage"] = json!({});
  done["outcome"] = json!("results");
  done["count"] = json!(1);
  assert_eq!(
    validate_event(&mut pending, &mut done),
    Err("INVALID_DONE".into())
  );
  done["count"] = json!(2);
  assert_eq!(validate_event(&mut pending, &mut done), Ok(true));
  done["outcome"] = json!("empty");
  assert_eq!(
    validate_event(&mut pending, &mut done),
    Err("INVALID_DONE".into())
  );
}
#[test]
fn text_has_an_explicit_per_record_byte_limit() {
  let mut pending = scoped();
  for index in 0..64 {
    let mut event = bound("records");
    event["records"] = json!([{"type":"post","id":"1","textPart":{"index":index,"text":"a".repeat(65536),"final":false}}]);
    assert_eq!(validate_event(&mut pending, &mut event), Ok(false));
  }
  let mut event = bound("records");
  event["records"] =
    json!([{"type":"post","id":"1","textPart":{"index":64,"text":"a","final":true}}]);
  assert_eq!(
    validate_event(&mut pending, &mut event),
    Err("TEXT_LIMIT".into())
  );
}
#[test]
fn media_open_count_is_independent_from_total_completed_files() {
  let mut pending = scoped();
  let mut open = bound("media_open");
  open["fileName"] = json!("asset.bin");
  open["mimeType"] = json!("application/octet-stream");
  open["sourceUrl"] = json!("https://t.me/test/1");
  open["declaredBytes"] = json!(0);
  for index in 0..8 {
    open["mediaId"] = json!(format!("m{index}"));
    assert_eq!(validate_event(&mut pending, &mut open), Ok(false));
  }
  open["mediaId"] = json!("m8");
  assert_eq!(
    validate_event(&mut pending, &mut open),
    Err("MEDIA_LIMIT".into())
  );
  let mut close = bound("media_close");
  close["mediaId"] = json!("m0");
  close["totalBytes"] = json!(0);
  assert_eq!(validate_event(&mut pending, &mut close), Ok(false));
  assert_eq!(validate_event(&mut pending, &mut open), Ok(false));
}
#[test]
fn native_frames_require_newline_and_enforce_byte_limit() {
  use std::io::{BufReader, Cursor};
  let mut reader = BufReader::new(Cursor::new(b"{}\n"));
  assert_eq!(read_frame(&mut reader).unwrap(), Some(b"{}".to_vec()));
  assert_eq!(read_frame(&mut reader).unwrap(), None);
  let mut reader = BufReader::new(Cursor::new(b"{}"));
  assert!(read_frame(&mut reader).is_err());
  let mut reader = BufReader::new(Cursor::new(vec![b'x'; MAX_FRAME + 1]));
  assert!(read_frame(&mut reader).is_err());
}
#[test]
fn cancelled_run_remains_busy_until_owned_terminal_settlement() {
  let mut leases = HashMap::new();
  for index in 0..MAX_TELEGRAM_RUNS {
    let mut lease = scoped();
    lease.cancelled = true;
    lease.deadline = Instant::now() - Duration::from_secs(1);
    leases.insert(format!("job{index}"), lease);
  }
  let mut providers = vec![
    json!({"provider":"telegram","state":"ready","reason":"READY","operations":["read"],"accountRef":"account-ref","accountEpoch":"epoch-1"}),
    json!({"provider":"x","state":"ready"}),
  ];
  busy_provider_status(&mut providers, &leases, &HashMap::new());
  assert_eq!(providers[0]["state"], json!("unavailable"));
  assert_eq!(providers[0]["reason"], json!("PROVIDER_BUSY"));
  assert_eq!(providers[0]["accountRef"], json!("account-ref"));
  assert_eq!(providers[0]["operations"], json!(["read"]));
  assert_eq!(providers[1]["state"], json!("ready"));
  leases.clear();
  let mut fresh = vec![json!({"provider":"telegram","state":"ready"})];
  busy_provider_status(&mut fresh, &leases, &HashMap::new());
  assert_eq!(fresh[0]["state"], json!("ready"));
}
#[test]
fn owner_run_status_gets_trusted_runtime_before_transport() {
  let mut pending = pending();
  let mut event = json!({"kind":"status","providers":[{"provider":"telegram","state":"ready","operations":["read"],"accountRef":"account-ref","accountEpoch":"epoch-1"}]});
  assert!(event.get("runtimeId").is_none());
  stamp_status_runtime(&mut event, "trusted-runtime");
  assert_eq!(event["runtimeId"], json!("trusted-runtime"));
  assert_eq!(validate_event(&mut pending, &mut event), Ok(false));
  event["runtimeId"] = json!("producer-selected");
  stamp_status_runtime(&mut event, "trusted-runtime");
  assert_eq!(event["runtimeId"], json!("trusted-runtime"));
}
#[test]
fn sent_join_stale_scope_preserves_typed_uncertainty() {
  let mut pending = scoped();
  let mut error = json!({"kind":"error","code":"STALE_ACCOUNT","completionUncertain":true,"reason":"private raw exception"});
  assert_eq!(validate_event(&mut pending, &mut error), Ok(true));
  assert_eq!(error["completionUncertain"], json!(true));
  assert_eq!(error["reason"], json!("remote_completion_uncertain"));
  let mut plain = json!({"kind":"error","code":"STALE_ACCOUNT","completionUncertain":"true","reason":"private raw exception"});
  assert_eq!(validate_event(&mut pending, &mut plain), Ok(true));
  assert!(plain.get("completionUncertain").is_none());
  assert_eq!(plain["reason"], json!("STALE_ACCOUNT"));
}

fn lease(provider: &str) -> Draining {
  Draining {
    nonce: "n".into(),
    provider: provider.into(),
  }
}
#[test]
fn telegram_has_three_slots_and_other_providers_one() {
  assert_eq!(provider_capacity(Some("telegram")), 3);
  assert_eq!(provider_capacity(Some("x")), 1);
  assert_eq!(provider_capacity(Some("instagram")), 1);
  let mut leases = HashMap::new();
  leases.insert("a".to_string(), lease("telegram"));
  leases.insert("b".to_string(), lease("x"));
  let mut providers = vec![
    json!({"provider":"telegram","state":"ready"}),
    json!({"provider":"x","state":"ready"}),
  ];
  busy_provider_status(&mut providers, &HashMap::new(), &leases);
  assert_eq!(providers[0]["state"], json!("ready"));
  assert_eq!(providers[1]["reason"], json!("PROVIDER_BUSY"));
  // Running requests and draining leases fill the same three slots
  let mut running = HashMap::new();
  running.insert("r1".to_string(), scoped());
  running.insert("r2".to_string(), scoped());
  let mut telegram = vec![json!({"provider":"telegram","state":"ready"})];
  busy_provider_status(&mut telegram, &running, &HashMap::new());
  assert_eq!(telegram[0]["state"], json!("ready"));
  let mut one = HashMap::new();
  one.insert("a".to_string(), lease("telegram"));
  busy_provider_status(&mut telegram, &running, &one);
  assert_eq!(telegram[0]["reason"], json!("PROVIDER_BUSY"));
}
#[test]
fn emergency_cap_counts_accepted_starts_and_names_the_wait() {
  let start = Instant::now();
  let mut window = VecDeque::new();
  for index in 0..EMERGENCY_RUNS_PER_MINUTE {
    let at = start + Duration::from_millis(index as u64 * 100);
    assert_eq!(emergency_check(&mut window, at, EMERGENCY_RUNS_PER_MINUTE), Ok(()));
  }
  let refused = start + Duration::from_secs(10);
  let wait = emergency_check(&mut window, refused, EMERGENCY_RUNS_PER_MINUTE).unwrap_err();
  assert_eq!(wait, Duration::from_secs(50));
  assert_eq!(window.len(), EMERGENCY_RUNS_PER_MINUTE);
  // The oldest start leaves the window after a minute
  let later = start + Duration::from_secs(60);
  assert_eq!(emergency_check(&mut window, later, EMERGENCY_RUNS_PER_MINUTE), Ok(()));
  assert_eq!(window.len(), EMERGENCY_RUNS_PER_MINUTE);
}
#[test]
fn stage_two_operations_are_telegram_only() {
  for operation in ["probe", "comments", "topics", "similar_channels", "invite_preview", "sticker_pack", "transcribe_audio"] {
    assert!(operation_allowed("telegram", operation));
    assert!(!operation_allowed("x", operation));
    assert!(!operation_allowed("instagram", operation));
    assert!(!operation_allowed("unknown", operation));
  }
}
#[test]
fn sticker_pack_records_require_matching_run_and_account_scope() {
  let mut pending = pending();
  pending.sticker_pack = true;
  let mut status = json!({"kind":"status","providers":[{
    "provider":"telegram","state":"ready","operations":["sticker_pack"],"accountRef":"account-ref","accountEpoch":"epoch-1"
  }]});
  let mut records = bound("records");
  records["records"] = json!([{
    "type":"telegram.sticker_pack","id":"sticker-pack:Example_video","title":"Example title","shortName":"Example_video",
    "kind":"sticker","count":7,"owned":true,"link":"https://t.me/addstickers/Example_video"
  }]);
  assert_eq!(validate_event(&mut pending, &mut records), Err("ACCOUNT_SCOPE_REQUIRED".into()));
  let mut stale = status.clone();
  stale["providers"][0]["accountEpoch"] = json!("other-account");
  assert_eq!(validate_event(&mut pending, &mut stale), Err("STALE_ACCOUNT".into()));
  assert_eq!(validate_event(&mut pending, &mut status), Ok(false));
  assert_eq!(validate_event(&mut pending, &mut bound("scope")), Ok(false));
  let mut extra = records.clone();
  extra["records"][0]["uploadKey"] = json!("private");
  assert_eq!(validate_event(&mut pending, &mut extra), Err("INVALID_RECORDS".into()));
  let mut profile = records.clone();
  profile["records"][0]["profileStatus"] = json!({"emoji":"🔥","active":true});
  assert_eq!(validate_event(&mut pending, &mut profile), Err("INVALID_RECORDS".into()));
  assert_eq!(validate_event(&mut pending, &mut records), Ok(false));
  assert_eq!(validate_event(&mut scoped(), &mut records), Err("INVALID_RECORDS".into()));
  pending.sticker_profile_status = true;
  assert_eq!(validate_event(&mut pending, &mut records), Err("INVALID_RECORDS".into()));
  assert_eq!(validate_event(&mut pending, &mut profile), Ok(false));
}
#[test]
fn status_keeps_valid_capabilities_and_drops_invalid_ones() {
  let mut pending = pending();
  pending.method = "status".into();
  let mut event = json!({"kind":"status","providers":[{"provider":"telegram","state":"ready","operations":["read","probe"],"maxConcurrent":3,"features":["offset_date","min_id","media_spool"]}]});
  assert_eq!(validate_event(&mut pending, &mut event), Ok(true));
  assert_eq!(event["providers"][0]["maxConcurrent"], json!(3));
  assert_eq!(
    event["providers"][0]["features"],
    json!(["offset_date", "min_id", "media_spool"])
  );
  for (slots, features) in [
    (json!(4), json!(["ok"])),
    (json!(0), json!(["Bad-Name"])),
    (json!("3"), json!("offset_date")),
    (json!(2), json!(vec!["a"; 17])),
  ] {
    let mut event = json!({"kind":"status","providers":[{"provider":"telegram","state":"ready","maxConcurrent":slots,"features":features}]});
    assert_eq!(validate_event(&mut pending, &mut event), Ok(true));
    let provider = &event["providers"][0];
    assert!(provider.get("features").is_none() || provider["features"] == json!(["ok"]));
    assert!(provider.get("maxConcurrent").is_none() || provider["maxConcurrent"] == json!(2));
  }
  let mut social = json!({"kind":"status","providers":[{"provider":"x","state":"ready","maxConcurrent":3,"features":["offset_date"]}]});
  assert_eq!(validate_event(&mut pending, &mut social), Ok(true));
  assert!(social["providers"][0].get("maxConcurrent").is_none());
  assert!(social["providers"][0].get("features").is_none());
}
#[test]
fn rate_limit_error_keeps_structured_wait_and_drops_invalid_fields() {
  let mut pending = scoped();
  let mut error = json!({"kind":"error","code":"RATE_LIMITED","seconds":31,"waitKind":"FLOOD_WAIT","retryAfterMs":31000,"reason":"raw text"});
  assert_eq!(validate_event(&mut pending, &mut error), Ok(true));
  assert_eq!(error["code"], json!("RATE_LIMITED"));
  assert_eq!(error["reason"], json!("RATE_LIMITED"));
  assert_eq!(error["seconds"], json!(31));
  assert_eq!(error["waitKind"], json!("FLOOD_WAIT"));
  assert_eq!(error["retryAfterMs"], json!(31000));
  let mut bad = json!({"kind":"error","code":"RATE_LIMITED","seconds":86401,"waitKind":"flood wait","retryAfterMs":-5});
  assert_eq!(validate_event(&mut pending, &mut bad), Ok(true));
  assert!(bad.get("seconds").is_none());
  assert!(bad.get("waitKind").is_none());
  assert!(bad.get("retryAfterMs").is_none());
}
#[test]
fn done_may_carry_a_structured_flood_wait_for_the_daemon() {
  let mut pending = scoped();
  let mut records = bound("records");
  records["records"] = json!([{"type":"post","id":"1"}]);
  assert_eq!(validate_event(&mut pending, &mut records), Ok(false));
  let mut done = bound("done");
  done["outcome"] = json!("partial");
  done["count"] = json!(1);
  done["coverage"] = json!({});
  done["reason"] = json!("FLOOD_WAIT");
  done["floodWait"] = json!({"seconds":12,"waitKind":"FLOOD_WAIT"});
  assert_eq!(validate_event(&mut pending, &mut done), Ok(true));
  assert_eq!(done["floodWait"]["seconds"], json!(12));
}
#[test]
fn spool_plan_accepts_only_checked_hex_aligned_offsets_for_telegram() {
  let key = "0123456789abcdef0123456789abcdef";
  let plan = parse_spool(Some("telegram"), &json!({"mediaSink":"spool","mediaKey":key,"resumeOffset":2097152}))
    .unwrap()
    .unwrap();
  assert_eq!(plan.key, key);
  assert_eq!(plan.resume_offset, 2097152);
  assert!(parse_spool(Some("telegram"), &json!({"channel":"a"})).unwrap().is_none());
  assert!(parse_spool(Some("telegram"), &json!({"mediaSink":"json"})).unwrap().is_none());
  // JSON resume is allowed without a spool key
  assert!(parse_spool(Some("telegram"), &json!({"resumeOffset":1048576})).unwrap().is_none());
  for input in [
    json!({"mediaSink":"spool"}),
    json!({"mediaSink":"spool","mediaKey":"../../x"}),
    json!({"mediaSink":"spool","mediaKey":key,"resumeOffset":4096}),
    json!({"mediaSink":"json","mediaKey":key}),
    json!({"mediaSink":"elsewhere"}),
    json!({"mediaSink":7}),
  ] {
    assert!(parse_spool(Some("telegram"), &input).is_err(), "{input}");
  }
  assert!(parse_spool(Some("x"), &json!({"mediaSink":"spool","mediaKey":key})).is_err());
}
fn spool_pending() -> Pending {
  let mut pending = scoped();
  pending.spool = Some(SpoolPlan {
    key: "0123456789abcdef0123456789abcdef".into(),
    resume_offset: 0,
  });
  pending
}
fn media_open(sink: Option<&str>, declared: u64, resume_from: Option<u64>) -> Value {
  let mut open = bound("media_open");
  open["mediaId"] = json!("m");
  open["fileName"] = json!("asset.bin");
  open["mimeType"] = json!("application/octet-stream");
  open["sourceUrl"] = json!("https://t.me/test/1");
  open["declaredBytes"] = json!(declared);
  if let Some(sink) = sink {
    open["sink"] = json!(sink);
  }
  if let Some(resume_from) = resume_from {
    open["resumeFrom"] = json!(resume_from);
  }
  open
}
fn dummy_writer() -> SharedSpool {
  let root = std::env::var_os("EGOIST_RELAY_TEST_WORK")
    .or_else(|| std::env::var_os("EGOIST_RELAY_AUDIT_WORK"))
    .map(PathBuf::from)
    .expect("Native file tests require EGOIST_RELAY_TEST_WORK or EGOIST_RELAY_AUDIT_WORK")
    .join(format!("bridge-spool-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&root).unwrap();
  let writer = SpoolWriter::open(
    &root,
    "0123456789abcdef0123456789abcdef",
    "fedcba9876543210",
    3 * crate::research::spool::ALIGN,
    0,
    &|_| Some(u64::MAX),
  )
  .unwrap();
  Arc::new(Mutex::new(Some(writer)))
}
#[test]
fn spool_media_requires_matching_sink_and_never_accepts_base64_chunks() {
  let mut pending = spool_pending();
  // A JSON open in spool mode and a spool open in JSON mode are both protocol errors
  assert_eq!(
    validate_event(&mut pending, &mut media_open(None, 10, None)),
    Err("INVALID_MEDIA".into())
  );
  let mut plain = scoped();
  assert_eq!(
    validate_event(&mut plain, &mut media_open(Some("spool"), 10, None)),
    Err("INVALID_MEDIA".into())
  );
  // The native side attaches the writer before the open event is accepted
  assert_eq!(
    validate_event(&mut pending, &mut media_open(Some("spool"), 10, None)),
    Err("INVALID_MEDIA".into())
  );
  pending.spool_writer = Some(dummy_writer());
  assert_eq!(
    validate_event(&mut pending, &mut media_open(Some("spool"), 3 * crate::research::spool::ALIGN, None)),
    Ok(false)
  );
  let mut chunk = bound("media_chunk");
  chunk["mediaId"] = json!("m");
  chunk["sequence"] = json!(0);
  chunk["base64"] = json!("AA==");
  assert_eq!(validate_event(&mut pending, &mut chunk), Err("INVALID_MEDIA".into()));
  // A second open stream is refused: spool mode keeps one file at a time
  let mut second = media_open(Some("spool"), 10, None);
  second["mediaId"] = json!("m2");
  assert_eq!(validate_event(&mut pending, &mut second), Err("MEDIA_LIMIT".into()));
}
#[test]
fn spool_chunks_follow_order_size_and_declared_length() {
  let mut pending = spool_pending();
  pending.spool_writer = Some(dummy_writer());
  let declared = 3 * crate::research::spool::ALIGN;
  assert_eq!(
    validate_event(&mut pending, &mut media_open(Some("spool"), declared, None)),
    Ok(false)
  );
  let mib = crate::research::spool::ALIGN;
  assert!(account_spool_chunk(&mut pending, "m", 1, mib).is_err());
  assert!(account_spool_chunk(&mut pending, "m", 0, 0).is_err());
  assert!(account_spool_chunk(&mut pending, "m", 0, crate::research::spool::MAX_CHUNK as u64 + 1).is_err());
  assert!(account_spool_chunk(&mut pending, "other", 0, mib).is_err());
  assert!(account_spool_chunk(&mut pending, "m", 0, mib).is_ok());
  assert!(account_spool_chunk(&mut pending, "m", 1, 2 * mib).is_ok());
  // One byte over the declared length is refused
  assert_eq!(
    account_spool_chunk(&mut pending, "m", 2, 1).err(),
    Some("MEDIA_LIMIT".into())
  );
  assert_eq!(pending.total_bytes, 3 * mib);
  // Closing needs the verified native result and the exact byte count
  let mut close = bound("media_close");
  close["mediaId"] = json!("m");
  close["totalBytes"] = json!(declared);
  assert_eq!(validate_event(&mut pending, &mut close), Err("MEDIA_SIZE_MISMATCH".into()));
  close["spool"] = json!({"name":"x.done","bytes":declared,"sha256":"00"});
  assert_eq!(validate_event(&mut pending, &mut close), Ok(false));
  assert!(pending.spool_writer.is_none());
}
#[test]
fn resumed_media_counts_the_prefix_and_checks_the_aligned_offset() {
  let mib = crate::research::spool::ALIGN;
  // JSON path resume
  let mut pending = scoped();
  assert_eq!(
    validate_event(&mut pending, &mut media_open(None, 3 * mib, Some(mib + 1))),
    Err("INVALID_MEDIA".into())
  );
  assert_eq!(
    validate_event(&mut pending, &mut media_open(None, 3 * mib, Some(3 * mib))),
    Err("INVALID_MEDIA".into())
  );
  assert_eq!(
    validate_event(&mut pending, &mut media_open(None, 3 * mib, Some(2 * mib))),
    Ok(false)
  );
  let mut chunk = bound("media_chunk");
  chunk["mediaId"] = json!("m");
  chunk["sequence"] = json!(0);
  chunk["base64"] = json!("AA==");
  assert_eq!(validate_event(&mut pending, &mut chunk), Ok(false));
  let mut early = bound("media_close");
  early["mediaId"] = json!("m");
  early["totalBytes"] = json!(3 * mib);
  assert_eq!(validate_event(&mut pending, &mut early), Err("MEDIA_SIZE_MISMATCH".into()));
  // A page cannot smuggle spool fields into a JSON-mode close
  let mut pending = scoped();
  assert_eq!(
    validate_event(&mut pending, &mut media_open(None, 1, None)),
    Ok(false)
  );
  let mut chunk = bound("media_chunk");
  chunk["mediaId"] = json!("m");
  chunk["sequence"] = json!(0);
  chunk["base64"] = json!("AA==");
  assert_eq!(validate_event(&mut pending, &mut chunk), Ok(false));
  let mut close = bound("media_close");
  close["mediaId"] = json!("m");
  close["totalBytes"] = json!(1);
  close["spool"] = json!({"name":"../../evil","bytes":1,"sha256":"00"});
  close["sink"] = json!("spool");
  assert_eq!(validate_event(&mut pending, &mut close), Ok(false));
  assert!(close.get("spool").is_none());
  assert!(close.get("sink").is_none());
}
#[test]
fn spool_resume_offset_must_match_the_request_input() {
  let mib = crate::research::spool::ALIGN;
  let mut pending = spool_pending();
  pending.spool.as_mut().unwrap().resume_offset = 2 * mib;
  pending.spool_writer = Some(dummy_writer());
  assert_eq!(
    validate_event(&mut pending, &mut media_open(Some("spool"), 3 * mib, Some(mib))),
    Err("INVALID_MEDIA".into())
  );
  assert_eq!(
    validate_event(&mut pending, &mut media_open(Some("spool"), 3 * mib, Some(2 * mib))),
    Ok(false)
  );
  assert_eq!(pending.media.get("m").unwrap().bytes, 2 * mib);
}
