use serde_json::Value;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tauri::Manager;

pub(crate) const MAX_FEATURES: usize = 16;
pub(crate) const MAX_WAIT_SECONDS: u64 = 86400;
pub(crate) const MAX_TELEGRAM_RUNS: usize = 3;
pub(crate) const MAX_FRAME: usize = 262144;
pub(crate) const EMERGENCY_WINDOW: Duration = Duration::from_secs(60);

// A provider is busy only when every slot is taken by a pending run or a lease that still drains
#[cfg(windows)]
// Check-and-record: a start is counted only when it is accepted
pub(crate) fn emergency_check(window: &mut VecDeque<Instant>, now: Instant, cap: usize) -> Result<(), Duration> {
  while window
    .front()
    .is_some_and(|started| now.duration_since(*started) >= EMERGENCY_WINDOW)
  {
    window.pop_front();
  }
  if window.len() >= cap {
    let oldest = *window.front().unwrap();
    return Err(EMERGENCY_WINDOW.saturating_sub(now.duration_since(oldest)));
  }
  window.push_back(now);
  Ok(())
}

pub(crate) fn identifier(value: &str, maximum: usize) -> bool {
  !value.is_empty()
    && value.len() <= maximum
    && value
      .bytes()
      .all(|byte| byte.is_ascii_alphanumeric() || b"_.:-".contains(&byte))
}

pub(crate) fn code(value: &str) -> bool {
  !value.is_empty()
    && value.len() <= 80
    && value
      .bytes()
      .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
}

pub(crate) fn operation_allowed(provider: &str, operation: &str) -> bool {
  let common = matches!(
    operation,
    "discover" | "read" | "search" | "channel_history" | "chat_export" | "download"
  );
  match provider {
    "telegram" => {
      common
        || matches!(
          operation,
          "chat_info" | "join_chat" | "probe" | "comments" | "topics" | "similar_channels" | "invite_preview" | "sticker_pack" | "transcribe_audio"
        )
    }
    "x" => common || matches!(operation, "profile" | "article" | "read_thread"),
    "instagram" => common || matches!(operation, "profile" | "read_thread"),
    _ => false,
  }
}

pub(crate) fn valid_input(value: &Value, depth: usize, nodes: &mut usize) -> bool {
  *nodes += 1;
  if depth > 12 || *nodes > 10000 {
    return false;
  }
  match value {
    Value::Array(items) => {
      items.len() <= 1000 && items.iter().all(|item| valid_input(item, depth + 1, nodes))
    }
    Value::Object(items) => items.iter().all(|(key, item)| {
      !matches!(
        key.as_str(),
        "script"
          | "eval"
          | "method"
          | "args"
          | "headers"
          | "cookies"
          | "session"
          | "authKey"
          | "accessHash"
          | "outputDirectory"
          | "stateRoot"
          | "path"
          | "expectedAccount"
          | "__proto__"
          | "prototype"
          | "constructor"
      ) && valid_input(item, depth + 1, nodes)
    }),
    _ => true,
  }
}

pub(crate) fn trusted_main(webview: &tauri::Webview) -> bool {
  if webview.label() != "main" {
    return false;
  }
  let Ok(origin) = webview.url() else {
    return false;
  };
  (origin.scheme() == "tauri" && origin.host_str() == Some("localhost"))
    || (matches!(origin.scheme(), "http" | "https")
      && origin.host_str() == Some("tauri.localhost")
      && origin.port().is_none())
    || (cfg!(debug_assertions)
      && origin.scheme() == "http"
      && origin.host_str() == Some("localhost")
      && origin.port() == Some(1234))
}

pub(crate) fn resource(app: &tauri::AppHandle, name: &str) -> Result<PathBuf, String> {
  let mut candidates = Vec::new();
  if let Ok(directory) = app.path().resource_dir() {
    candidates.push(directory.join("runtime/research").join(name));
  }
  if let Ok(executable) = std::env::current_exe()
    && let Some(directory) = executable.parent()
  {
    candidates.push(directory.join("runtime/research").join(name));
    candidates.push(directory.join("resources/runtime/research").join(name));
  }
  #[cfg(debug_assertions)]
  candidates.push(
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
      .join("../runtime/research")
      .join(name),
  );
  candidates
    .into_iter()
    .find(|candidate| candidate.is_file())
    .ok_or_else(|| "BRIDGE_RESOURCE_MISSING".into())
}

pub(crate) fn process_started_at() -> Result<u64, String> {
  #[repr(C)]
  #[derive(Default)]
  struct FileTime {
    low: u32,
    high: u32,
  }
  #[link(name = "kernel32")]
  unsafe extern "system" {
    fn GetCurrentProcess() -> *mut std::ffi::c_void;
    fn GetProcessTimes(
      process: *mut std::ffi::c_void,
      created: *mut FileTime,
      exited: *mut FileTime,
      kernel: *mut FileTime,
      user: *mut FileTime,
    ) -> i32;
  }
  let (mut created, mut exited, mut kernel, mut user) = (
    FileTime::default(),
    FileTime::default(),
    FileTime::default(),
    FileTime::default(),
  );
  if unsafe {
    GetProcessTimes(
      GetCurrentProcess(),
      &mut created,
      &mut exited,
      &mut kernel,
      &mut user,
    )
  } == 0
  {
    return Err("BRIDGE_PROCESS_IDENTITY_UNAVAILABLE".into());
  }
  (((created.high as u64) << 32 | created.low as u64) / 10000)
    .checked_sub(11644473600000)
    .ok_or_else(|| "BRIDGE_PROCESS_IDENTITY_UNAVAILABLE".into())
}

pub(crate) fn epoch(value: &Value) -> Option<String> {
  if let Some(value) = value.as_str() {
    identifier(value, 128).then(|| value.to_string())
  } else {
    value.as_u64().map(|value| value.to_string())
  }
}

pub(crate) fn binding(event: &Value) -> Option<(String, String)> {
  let account_ref = event.get("accountRef")?.as_str()?;
  if !identifier(account_ref, 160) {
    return None;
  }
  Some((account_ref.to_string(), epoch(event.get("accountEpoch")?)?))
}

pub(crate) fn decoded_size(base64: &str) -> Option<u64> {
  if base64.is_empty() || base64.len() > 65536 || base64.len() % 4 != 0 {
    return None;
  }
  let padding = base64
    .bytes()
    .rev()
    .take_while(|byte| *byte == b'=')
    .count();
  if padding > 2
    || !base64[..base64.len() - padding]
      .bytes()
      .all(|byte| byte.is_ascii_alphanumeric() || b"+/".contains(&byte))
  {
    return None;
  }
  Some((base64.len() / 4 * 3 - padding) as u64)
}

pub(crate) fn sanitize_wait(event: &mut Value) {
  let Some(fields) = event.as_object_mut() else {
    return;
  };
  if !fields
    .get("seconds")
    .and_then(Value::as_u64)
    .is_some_and(|seconds| seconds <= MAX_WAIT_SECONDS)
  {
    fields.remove("seconds");
  }
  if !fields
    .get("waitKind")
    .and_then(Value::as_str)
    .is_some_and(|kind| kind.len() <= 32 && code(kind))
  {
    fields.remove("waitKind");
  }
  if !fields
    .get("retryAfterMs")
    .and_then(Value::as_u64)
    .is_some_and(|millis| millis <= MAX_WAIT_SECONDS * 1000)
  {
    fields.remove("retryAfterMs");
  }
}

pub(crate) fn sanitize_capabilities(fields: &mut serde_json::Map<String, Value>, is_telegram: bool) {
  let slots_ok = is_telegram
    && fields
      .get("maxConcurrent")
      .and_then(Value::as_u64)
      .is_some_and(|slots| (1..=MAX_TELEGRAM_RUNS as u64).contains(&slots));
  if !slots_ok {
    fields.remove("maxConcurrent");
  }
  let features_ok = is_telegram
    && fields.get("features").and_then(Value::as_array).is_some_and(|features| {
      features.len() <= MAX_FEATURES
        && features.iter().all(|feature| {
          feature.as_str().is_some_and(|name| {
            !name.is_empty()
              && name.len() <= 32
              && name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
          })
        })
    });
  if !features_ok {
    fields.remove("features");
  }
}

pub(crate) fn stamp_status_runtime(event: &mut Value, runtime_id: &str) {
  if event.get("kind").and_then(Value::as_str) == Some("status") {
    event["runtimeId"] = Value::String(runtime_id.to_string());
  }
}

pub(crate) struct MediaChunk {
  pub(crate) request_id: String,
  pub(crate) nonce: String,
  pub(crate) media_id: String,
  pub(crate) sequence: u64,
  pub(crate) bytes: Vec<u8>,
}

pub(crate) fn parse_media_chunk(request: &tauri::ipc::Request<'_>) -> Result<MediaChunk, String> {
  let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
    return Err("INVALID_MEDIA".into());
  };
  let header = |name: &str| {
    request
      .headers()
      .get(name)
      .and_then(|value| value.to_str().ok())
      .map(str::to_string)
      .ok_or_else(|| "INVALID_MEDIA".to_string())
  };
  let chunk = MediaChunk {
    request_id: header("x-request-id")?,
    nonce: header("x-nonce")?,
    media_id: header("x-media-id")?,
    sequence: header("x-sequence")?
      .parse()
      .map_err(|_| "INVALID_MEDIA".to_string())?,
    bytes: bytes.clone(),
  };
  if !identifier(&chunk.request_id, 64)
    || chunk.nonce.len() != 64
    || !chunk.nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
    || !identifier(&chunk.media_id, 128)
    || chunk.bytes.is_empty()
    || chunk.bytes.len() > crate::research::spool::MAX_CHUNK
  {
    return Err("INVALID_MEDIA".into());
  }
  Ok(chunk)
}

