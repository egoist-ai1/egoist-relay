use super::*;

#[test]
fn idle_close_rule() {
  let long = IDLE_CLOSE + Duration::from_secs(1);
  assert!(idle_close_due(false, 0, false, long));
  assert!(!idle_close_due(false, 0, false, IDLE_CLOSE - Duration::from_secs(1)));
  assert!(!idle_close_due(true, 0, false, long));
  assert!(!idle_close_due(false, 1, false, long));
  assert!(!idle_close_due(false, 0, true, long));
}

#[test]
fn account_ref_is_stable_opaque_and_per_identity() {
  let first = stable_account_ref("x", "x:owner");
  assert_eq!(first, stable_account_ref("x", "x:owner"));
  assert_ne!(first, stable_account_ref("x", "x:other"));
  assert_ne!(first, stable_account_ref("instagram", "x:owner"));
  assert!(first.len() <= 128 && !first.contains("owner"));
}

#[test]
fn probe_is_cached_for_five_minutes() {
  assert!(probe_due(true, false, 0, None, false, false, 0));
  assert!(!probe_due(true, false, 0, Some(Duration::from_secs(20)), false, false, 0));
  assert!(!probe_due(true, false, 0, Some(PROBE_INTERVAL), false, false, 0));
  assert!(probe_due(true, false, 0, Some(PROBE_INTERVAL + Duration::from_secs(1)), false, false, 0));
  assert!(!probe_due(true, true, 0, None, false, false, 0));
  assert!(!probe_due(true, false, 2, None, false, false, 0));
}

#[test]
fn probe_warms_missing_window_until_account_is_proven() {
  // Пока аккаунт не подтверждён, без окна греем сразу.
  assert!(probe_due(false, false, 0, None, false, false, 0));
  // После неудачи повтор не чаще PROBE_RETRY (не короче минуты).
  assert!(PROBE_RETRY >= Duration::from_secs(60));
  assert!(!probe_due(false, false, 0, Some(Duration::from_secs(20)), false, false, 1));
  assert!(!probe_due(false, false, 0, Some(PROBE_RETRY), false, false, 1));
  assert!(probe_due(false, false, 0, Some(PROBE_RETRY + Duration::from_secs(1)), false, false, 1));
  // Занято или есть очередь: окно не поднимаем.
  assert!(!probe_due(false, true, 0, None, false, false, 0));
  assert!(!probe_due(false, false, 1, None, false, false, 0));
}

#[test]
fn probe_leaves_proven_account_without_window_cached() {
  assert!(!probe_due(false, false, 0, None, true, false, 0));
  assert!(!probe_due(false, false, 0, Some(PROBE_INTERVAL * 2), true, false, 0));
}

#[test]
fn probe_backoff_doubles_up_to_cap() {
  assert_eq!(probe_backoff(0), PROBE_RETRY);
  assert_eq!(probe_backoff(1), Duration::from_secs(2 * 60));
  assert_eq!(probe_backoff(2), Duration::from_secs(4 * 60));
  assert_eq!(probe_backoff(3), Duration::from_secs(8 * 60));
  assert_eq!(probe_backoff(5), Duration::from_secs(30 * 60));
  assert_eq!(probe_backoff(u32::MAX), PROBE_RETRY_MAX);
  // Без окна: после трёх неудач повтор не раньше 8 минут.
  assert!(!probe_due(false, false, 0, Some(Duration::from_secs(7 * 60)), false, false, 3));
  assert!(probe_due(false, false, 0, Some(Duration::from_secs(8 * 60 + 1)), false, false, 3));
  // С открытым окном backoff не короче обычного интервала проб и растёт дальше него.
  assert!(!probe_due(true, false, 0, Some(Duration::from_secs(15 * 60)), true, false, 4));
  assert!(probe_due(true, false, 0, Some(Duration::from_secs(30 * 60 + 1)), true, false, 5));
}

#[test]
fn service_ready_reinit_only_for_owner_blocks_without_active_job() {
  assert!(service_ready_reinit("auth_required", "SESSION_NOT_AVAILABLE_IN_RESEARCH_VIEW", false));
  assert!(service_ready_reinit("challenge_required", "CHALLENGE_REQUIRED", false));
  assert!(!service_ready_reinit("auth_required", "SESSION_NOT_AVAILABLE_IN_RESEARCH_VIEW", true));
  assert!(!service_ready_reinit("unavailable", "DOM_ACCOUNT_PROBE_TIMEOUT", false));
  assert!(!service_ready_reinit("ready", "DOM_ACCOUNT_CONFIRMED", false));
}

#[test]
fn service_ready_keeps_probe_backoff_unless_owner_block_is_lifted() {
  // Повторный ready при неблокированном состоянии backoff не трогает
  let mut provider = Provider::new();
  provider.state = "unavailable";
  provider.reason = "DOM_ACCOUNT_PROBE_TIMEOUT";
  provider.probe_failures = 3;
  provider.last_probe = Some(Instant::now());
  apply_service_ready(&mut provider);
  assert_eq!(provider.probe_failures, 3);
  assert!(provider.last_probe.is_some());
  assert_eq!(provider.state, "unavailable");
  // Блок владельца снят: сброс и повторная проба
  provider.state = "auth_required";
  provider.reason = "SESSION_NOT_AVAILABLE_IN_RESEARCH_VIEW";
  apply_service_ready(&mut provider);
  assert_eq!(provider.probe_failures, 0);
  assert!(provider.last_probe.is_none());
  assert_eq!(provider.state, "initializing");
}

#[test]
fn probe_does_not_warm_when_owner_action_required() {
  assert!(owner_action_required("auth_required", "SESSION_NOT_AVAILABLE_IN_RESEARCH_VIEW"));
  assert!(owner_action_required("challenge_required", "CHALLENGE_REQUIRED"));
  assert!(owner_action_required("unavailable", "CHALLENGE_REQUIRED"));
  assert!(!owner_action_required("unavailable", "DOM_ACCOUNT_PROBE_TIMEOUT"));
  assert!(!owner_action_required("initializing", "DOM_ACCOUNT_PROOF_PENDING"));
  // Ни с окном, ни без него, сколько бы времени ни прошло.
  for view in [false, true] {
    assert!(!probe_due(view, false, 0, None, false, true, 0));
    assert!(!probe_due(view, false, 0, Some(PROBE_RETRY_MAX * 10), false, true, 0));
  }
}

fn dispatch_fixture() -> Provider {
  let mut state = Provider::new();
  state.view_generation = 3;
  state.active = Some(
    build_job(
      "x",
      "synthetic-request",
      "synthetic-nonce-0001",
      "profile",
      json!({"channel":"OpenAI","limit":1,"pageSize":1,"deadlineMs":3000,
      "expectedAccount":{"accountRef":"synthetic-account","accountEpoch":"synthetic-epoch"}}),
      "synthetic-job",
      3000,
    )
    .unwrap(),
  );
  state
}

fn attribution_job(source: &str) -> Job {
  build_job(
    "instagram",
    "synthetic-attribution",
    "synthetic-nonce-0001",
    "read",
    json!({"url":source,"limit":1,"pageSize":1,"deadlineMs":3000,
      "expectedAccount":{"accountRef":"synthetic-account","accountEpoch":"synthetic-epoch"}}),
    "synthetic-job",
    3000,
  )
  .unwrap()
}

#[test]
fn attribution_native_exact_provenance_and_legacy_schema_one() {
  let mut job = attribution_job("https://www.instagram.com/reel/SAME");
  let event = json!({"kind":"records","pageUrl":"https://www.instagram.com/owner/reel/SAME/","records":[{
    "schemaVersion":1,"provider":"instagram","type":"reel","id":"instagram:SAME","source":"https://www.instagram.com/owner/reel/SAME",
    "description":"profile metadata","sourceContext":{"pageUrl":"https://www.instagram.com/owner/reel/SAME/","requestedSource":job.targets[0].as_str(),"collection":"visible_dom"},
    "pageMetadata":{"sourceUrl":"https://www.instagram.com/owner/reel/SAME/","descriptionField":"description"}}]});
  assert!(validate_data_event("instagram", &mut job, &event).is_ok());
  for field in ["pageUrl", "requestedSource", "collection"] {
    let mut changed = event.clone();
    changed["records"][0]["sourceContext"][field] = json!("changed");
    assert!(
      validate_data_event(
        "instagram",
        &mut attribution_job("https://www.instagram.com/reel/SAME"),
        &changed
      )
      .is_err(),
      "{field}"
    );
  }
  let mut changed = event.clone();
  changed["records"][0]["pageMetadata"]["sourceUrl"] = json!("https://www.instagram.com/openai/");
  assert!(
    validate_data_event(
      "instagram",
      &mut attribution_job("https://www.instagram.com/reel/SAME"),
      &changed
    )
    .is_err()
  );
  for source in [
    "https://www.instagram.com/p/SAME",
    "https://www.instagram.com/reel/OTHER",
    "https://www.instagram.com/reel//SAME",
  ] {
    let mut changed = event.clone();
    changed["records"][0]["source"] = json!(source);
    assert!(
      validate_data_event(
        "instagram",
        &mut attribution_job("https://www.instagram.com/reel/SAME"),
        &changed
      )
      .is_err(),
      "{source}"
    );
  }
  let mut legacy = event.clone();
  legacy["records"][0]
    .as_object_mut()
    .unwrap()
    .remove("sourceContext");
  legacy["records"][0]
    .as_object_mut()
    .unwrap()
    .remove("pageMetadata");
  assert!(
    validate_data_event(
      "instagram",
      &mut attribution_job("https://www.instagram.com/reel/SAME"),
      &legacy
    )
    .is_ok()
  );
}

#[test]
fn attribution_native_text_roles_validate_ranges_scalar_boundaries_aliases_and_limits() {
  for good in [
    json!({"description":{"offset":0,"length":3}}),
    json!({"text":{"offset":0,"length":3},"description":{"offset":0,"length":3}}),
  ] {
    let ranges = text_field_ranges(&good).unwrap();
    assert_eq!(validate_text_ranges(&ranges, "a🙂", 0, true).unwrap(), 3);
  }
  for bad in [
    json!({}),
    json!({"constructor":{"offset":0,"length":3}}),
    json!({"text":{"offset":-1,"length":3}}),
    json!({"text":{"offset":0.5,"length":3}}),
    json!({"text":{"offset":0,"length":3,"extra":1}}),
    json!({"text":{"offset":0,"length":4194305}}),
    json!({"text":{"offset":0,"length":3},"description":{"offset":2,"length":1}}),
  ] {
    assert!(text_field_ranges(&bad).is_err());
  }
  for bad in [
    json!({"text":{"offset":0,"length":2}}),
    json!({"text":{"offset":0,"length":4}}),
  ] {
    assert!(validate_text_ranges(&text_field_ranges(&bad).unwrap(), "a🙂", 0, true).is_err());
  }
  let split = text_field_ranges(
    &json!({"text":{"offset":0,"length":3},"description":{"offset":4,"length":3}}),
  )
  .unwrap();
  let offset = validate_text_ranges(&split, "a🙂", 0, false).unwrap();
  assert!(validate_text_ranges(&split, "\nb🙂", offset, true).is_ok());
  assert!(validate_text_ranges(&split, "xb🙂", offset, true).is_err());
  let event = json!({"kind":"records","records":[{"schemaVersion":1,"type":"reel","id":"instagram:SAME","source":"https://www.instagram.com/reel/SAME", "textPart":{"index":0,"text":"x".repeat(60001),"final":false}}]});
  assert_eq!(
    validate_data_event(
      "instagram",
      &mut attribution_job("https://www.instagram.com/reel/SAME"),
      &event
    )
    .unwrap_err(),
    "INVALID_TEXT_PART"
  );
  let mut bounded_job = attribution_job("https://www.instagram.com/reel/SAME");
  for index in 0..70 {
    let event = json!({"kind":"records","records":[{"schemaVersion":1,"type":"reel","id":"instagram:SAME","source":"https://www.instagram.com/reel/SAME", "textPart":{"index":index,"text":"x".repeat(60000),"final":false}}]});
    let result = validate_data_event("instagram", &mut bounded_job, &event);
    if index == 69 {
      assert_eq!(result.unwrap_err(), "TEXT_LIMIT");
    } else {
      assert!(result.is_ok());
    }
  }
}

#[test]
fn attribution_actual_helper_wire_native_guards() {
  let Ok(file) = std::env::var("EGOIST_ATTRIBUTION_FIXTURE_FILE") else {
    return;
  };
  let fixtures: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
  let mut tested = 0;
  for fixture in fixtures.as_array().unwrap() {
    let request = &fixture["request"];
    let operation = request["operation"].as_str().unwrap();
    let mut input = request["input"].clone();
    input["limit"] = json!(1);
    input["deadlineMs"] = json!(3000);
    if operation == "read" {
      input["url"] = request["target"].clone();
    } else {
      input["channel"] = json!("openai");
    }
    let mut job = build_job(
      "instagram",
      "synthetic-wire",
      "synthetic-nonce-0001",
      operation,
      input,
      "synthetic-job",
      3000,
    )
    .unwrap();
    assert_eq!(job.targets[0].as_str(), request["target"].as_str().unwrap());
    let mut records = 0;
    for event in fixture["events"].as_array().unwrap() {
      if event["kind"] == "records" {
        validate_data_event("instagram", &mut job, event).unwrap();
        records += 1;
      }
    }
    assert!(records > 0);
    assert_eq!(job.records.len(), 1);
    assert!(job.text_parts.values().all(|part| part.final_part));
    tested += 1;
  }
  assert!(tested >= 7);
}

#[test]
fn document_lifecycle_rejects_old_controls_navigation_and_cancelled_starts() {
  let mut state = dispatch_fixture();
  assert!(!start_navigation(&mut state, 2, 1, false, false));
  assert!(!start_navigation(&mut state, 3, 1, true, false));
  assert!(!load_document(&mut state, 3, 1));
  assert!(start_navigation(&mut state, 3, 1, false, false));
  assert!(load_document(&mut state, 3, 1));
  let epoch = state.document_epoch;
  assert!(start_navigation(&mut state, 3, 1, false, false)); // redirect retains ID
  assert!(load_document(&mut state, 3, 1));
  assert_eq!(state.document_epoch, epoch);
  assert!(start_navigation(&mut state, 3, 1, false, true));
  let old = document_guard(&state, 3, 1, home("x")).unwrap();
  assert!(start_navigation(&mut state, 3, 2, false, false));
  assert!(load_document(&mut state, 3, 2));
  assert!(!start_navigation(&mut state, 3, 1, false, true)); // late redirect cannot replace current owner
  assert_eq!(state.navigation_id, 2);
  assert!(document_guard(&state, 3, 1, home("x")).is_none());
  assert!(prepare_document_envelope(&mut state, "x", &home("x"), &old, false).is_none());
  assert!(!load_document(&mut state, 2, 2));
  assert_eq!(state.document_epoch, epoch + 1);
}

#[test]
fn initialized_probe_starts_once_despite_delayed_finished_and_restarts_only_new_document() {
  let mut state = dispatch_fixture();
  start_navigation(&mut state, 3, 7, false, false);
  load_document(&mut state, 3, 7);
  let guard = document_guard(&state, 3, 7, home("x")).unwrap();
  let envelope = prepare_document_envelope(&mut state, "x", &home("x"), &guard, true).unwrap();
  assert_eq!(envelope["nonce"], "synthetic-nonce-0001");
  assert_eq!(envelope["documentEpoch"], state.document_epoch);
  assert!(envelope["input"].get("expectedAccount").is_none());
  assert!(prepare_document_envelope(&mut state, "x", &home("x"), &guard, true).is_none());
  assert!(prepare_document_envelope(&mut state, "x", &home("x"), &guard, false).is_none());
  start_navigation(&mut state, 3, 8, false, false);
  load_document(&mut state, 3, 8);
  let next = document_guard(&state, 3, 8, home("x")).unwrap();
  assert!(prepare_document_envelope(&mut state, "x", &home("x"), &next, false).is_some());
}

#[test]
fn collection_keeps_finished_gate_and_owned_nonce_phase_source_epoch_binding() {
  let mut state = dispatch_fixture();
  state.active.as_mut().unwrap().phase = Phase::Read;
  let source = state.active.as_ref().unwrap().targets[0].clone();
  start_navigation(&mut state, 3, 1, false, false);
  load_document(&mut state, 3, 1);
  let guard = document_guard(&state, 3, 1, source.clone()).unwrap();
  assert!(prepare_document_envelope(&mut state, "x", &source, &guard, true).is_none());
  for changed in ["https://evil.example/OpenAI", "https://x.com/Other"] {
    assert!(
      prepare_document_envelope(
        &mut state,
        "x",
        &Url::parse(changed).unwrap(),
        &guard,
        false
      )
      .is_none()
    );
  }
  state.active.as_mut().unwrap().nonce = "synthetic-nonce-0002".into();
  assert!(prepare_document_envelope(&mut state, "x", &source, &guard, false).is_none());
  state.active.as_mut().unwrap().nonce = guard.request_nonce.clone();
  state.epoch += 1;
  assert!(prepare_document_envelope(&mut state, "x", &source, &guard, false).is_none());
  state.epoch -= 1;
  assert!(prepare_document_envelope(&mut state, "x", &source, &guard, false).is_some());
}

#[test]
fn document_dispatch_rejects_cancel_deadline_closing_and_replaced_same_source_job() {
  let mut state = dispatch_fixture();
  start_navigation(&mut state, 3, 1, false, false);
  load_document(&mut state, 3, 1);
  let guard = document_guard(&state, 3, 1, home("x")).unwrap();
  state.active.as_mut().unwrap().canceled = true;
  assert!(prepare_document_envelope(&mut state, "x", &home("x"), &guard, true).is_none());
  state.active.as_mut().unwrap().canceled = false;
  state.active.as_mut().unwrap().closing = true;
  assert!(prepare_document_envelope(&mut state, "x", &home("x"), &guard, true).is_none());
  state.active.as_mut().unwrap().closing = false;
  state.active.as_mut().unwrap().expires = Instant::now();
  assert!(prepare_document_envelope(&mut state, "x", &home("x"), &guard, true).is_none());
  state.active.as_mut().unwrap().expires = Instant::now() + Duration::from_secs(1);
  state.active.as_mut().unwrap().id = "synthetic-replacement".into();
  // A delayed callback cannot mint a fresh guard bound to replacement B
  // before B starts its own navigation, even at the same exact source URL.
  assert!(document_guard(&state, 3, 1, home("x")).is_none());
  assert!(navigation_job(&state, 3, 1).is_none());
  assert!(prepare_document_envelope(&mut state, "x", &home("x"), &guard, false).is_none());
  assert!(state.dispatched.is_none());
  start_navigation(&mut state, 3, 2, false, false);
  load_document(&mut state, 3, 2);
  let fresh = document_guard(&state, 3, 2, home("x")).unwrap();
  assert!(prepare_document_envelope(&mut state, "x", &home("x"), &fresh, true).is_some());
}

#[test]
fn selected_instagram_post_routes_preserve_shortcode_and_share_canonical_binding() {
  let expected = source_url(
    "instagram",
    "read",
    "https://www.instagram.com/chatgpt/reel/Dc1ldDJyZDj",
  )
  .unwrap();
  assert_eq!(
    expected.as_str(),
    "https://www.instagram.com/reel/Dc1ldDJyZDj"
  );
  for route in [
    "/reel/Dc1ldDJyZDj",
    "/reels/Dc1ldDJyZDj/",
    "/chatgpt/reel/Dc1ldDJyZDj",
    "/chatgpt/reels/Dc1ldDJyZDj",
  ] {
    let actual = Url::parse(&format!("https://www.instagram.com{route}")).unwrap();
    assert!(same_source("instagram", &expected, &actual), "{route}");
  }
  for route in [
    "/reel/Other",
    "/p/Dc1ldDJyZDj",
    "/direct/t/123",
    "/chatgpt/reel/Dc1ldDJyZDj/extra",
  ] {
    assert!(
      !same_source(
        "instagram",
        &expected,
        &Url::parse(&format!("https://www.instagram.com{route}")).unwrap()
      ),
      "{route}"
    );
  }
  assert_eq!(
    source_url(
      "instagram",
      "download",
      "https://instagram.com/chatgpt/p/Ab_C-123"
    )
    .unwrap()
    .path(),
    "/p/Ab_C-123"
  );
}

#[test]
fn x_search_preserves_query_binding_and_normalized_host() {
  let source = Url::parse("https://x.com/search?q=OpenAI&f=live").unwrap();
  assert!(same_source(
    "x",
    &source,
    &Url::parse("https://twitter.com/search?q=OpenAI&f=live").unwrap()
  ));
  for other in [
    "https://x.com/search?q=Other&f=live",
    "https://x.com/search?q=OpenAI&f=top",
    "https://evil.example/search?q=OpenAI&f=live",
  ] {
    assert!(!same_source("x", &source, &Url::parse(other).unwrap()));
  }
}

#[test]
fn selected_instagram_aliases_reject_untrusted_and_malformed_routes() {
  let mut credential_url =
    Url::parse("https://www.instagram.com/chatgpt/reel/Dc1ldDJyZDj").unwrap();
  credential_url.set_username("synthetic_audit_user").unwrap();
  credential_url
    .set_password(Some("synthetic_audit_password"))
    .unwrap();
  for source in [
    "https://evil.example/chatgpt/reel/Dc1ldDJyZDj",
    "http://www.instagram.com/chatgpt/reel/Dc1ldDJyZDj",
    credential_url.as_str(),
    "https://www.instagram.com:444/chatgpt/reel/Dc1ldDJyZDj",
    "https://www.instagram.com/chatgpt/reel/Dc1ldDJyZDj/extra",
    "https://www.instagram.com/chat%2Fgpt/reel/Dc1ldDJyZDj",
    "https://www.instagram.com/chatgpt/reel/Dc1%2FldDJyZDj",
    "https://www.instagram.com/bad-handle/reel/Dc1ldDJyZDj",
    "https://www.instagram.com/direct/reel/Dc1ldDJyZDj",
    "https://www.instagram.com/chatgpt/reel/",
    "https://www.instagram.com/chatgpt/direct/t/123",
  ] {
    assert!(source_url("instagram", "read", source).is_err(), "{source}");
  }
  assert!(
    source_url(
      "instagram",
      "read_thread",
      "https://www.instagram.com/chatgpt/reel/Dc1ldDJyZDj"
    )
    .is_err()
  );
  assert_eq!(
    source_url(
      "instagram",
      "read_thread",
      "https://www.instagram.com/direct/t/123"
    )
    .unwrap()
    .path(),
    "/direct/t/123"
  );
  assert!(
    source_url(
      "instagram",
      "read",
      &format!("https://www.instagram.com/chatgpt/reel/{}", "A".repeat(129))
    )
    .is_err()
  );
}

#[test]
fn anchored_no_progress_preserves_checked_cursor_without_confirming_empty() {
  let cursor = json!({"schemaVersion":1,"provider":"x","operation":"chat_export","sourceKey":"fixture-source","accountEpoch":"fixture-epoch","targetIndex":0,"anchor":"https://x.com/OpenAI/status/3","offset":3});
  let event = json!({"accessible":true,"count":0,"partial":true,"emptyProof":false,"nextCursor":cursor.to_string(),"resumeProof":{"anchor":cursor["anchor"],"anchorReached":true,"recordsObserved":3},"coverage":{"completeness":"partial","unresolved":["cursor_no_progress"]}});
  let accepted = |original: Option<&Value>, value: &Value| {
    valid_no_progress_cursor(
      "x",
      "chat_export",
      "fixture-source",
      "fixture-epoch",
      0,
      original,
      value,
    )
  };
  assert!(accepted(Some(&cursor), &event));
  assert!(!accepted(None, &event));
  for (field, value) in [
    ("offset", json!(4)),
    ("accountEpoch", json!("other")),
    ("sourceKey", json!("other")),
    ("targetIndex", json!(1)),
    ("provider", json!("instagram")),
    ("operation", json!("search")),
    ("anchor", json!("https://x.com/OpenAI/status/4")),
  ] {
    let mut changed = cursor.clone();
    changed[field] = value;
    let mut forged = event.clone();
    forged["nextCursor"] = json!(changed.to_string());
    assert!(!accepted(Some(&cursor), &forged), "{field}");
  }
  for (path, value) in [
    (vec!["resumeProof", "anchor"], json!("other")),
    (vec!["resumeProof", "anchorReached"], json!(false)),
    (vec!["resumeProof", "recordsObserved"], json!(0)),
    (vec!["resumeProof", "recordsObserved"], json!(20_001)),
    (vec!["coverage", "unresolved"], json!([])),
    (vec!["coverage", "completeness"], json!("complete")),
    (vec!["emptyProof"], json!(true)),
    (vec!["partial"], json!(false)),
    (vec!["count"], json!(1)),
  ] {
    let mut forged = event.clone();
    let mut target = &mut forged;
    for key in &path[..path.len() - 1] {
      target = &mut target[*key];
    }
    target[*path.last().unwrap()] = value;
    assert!(!accepted(Some(&cursor), &forged), "{path:?}");
  }
  for field in ["resumeProof", "nextCursor", "coverage"] {
    let mut forged = event.clone();
    forged.as_object_mut().unwrap().remove(field);
    assert!(!accepted(Some(&cursor), &forged));
  }
}
