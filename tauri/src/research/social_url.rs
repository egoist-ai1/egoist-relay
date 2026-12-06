use std::{
  collections::{HashMap, HashSet},
  hash::{Hash, Hasher},
  time::{Duration, Instant},
};

use serde_json::Value;
use url::Url;

pub(crate) const OPERATIONS_X: &[&str] = &[
  "discover",
  "profile",
  "read",
  "search",
  "channel_history",
  "chat_export",
  "download",
  "article",
  "read_thread",
];
pub(crate) const OPERATIONS_IG: &[&str] = &[
  "discover",
  "profile",
  "read",
  "search",
  "channel_history",
  "chat_export",
  "download",
  "read_thread",
];







pub(crate) const MAX_MEDIA_FILES: usize = 500;
pub(crate) const IDLE_CLOSE: Duration = Duration::from_secs(30 * 60);
pub(crate) const PROBE_INTERVAL: Duration = Duration::from_secs(5 * 60);
pub(crate) const PROBE_RETRY: Duration = Duration::from_secs(2 * 60);
pub(crate) const PROBE_RETRY_MAX: Duration = Duration::from_secs(30 * 60);

// UTF16 descriptors mirror JavaScript string offsets; only scalar boundaries are valid.
// Track at most five ranges, without retaining another copy of a multi-MiB payload.
/// Пора ли закрыть research-окно: ни задачи, ни очереди, ни закрытия, простой достаточен.
/// Нужно ли перевести провайдера в `initializing` при `ready` основного окна: только если
/// блок прогрева стоял из-за входа/проверки безопасности и сейчас нет активной задачи.
/// Нужна ли пробная навигация: очередь пуста, задачи нет.
/// Окно открыто: прошлая проба старше `PROBE_INTERVAL`.
/// Окна нет: греем только пока аккаунт не подтверждён (`ready == false`), иначе взаимная
/// блокировка (демон не шлёт шаги без `ready`, `ready` даёт только проба, окно создаёт только
/// задача). Первая проба сразу, повтор после неудачи через `PROBE_RETRY`. Проба открывает скрытое
/// окно сама (`ensure_view`), закрывает его idle-watchdog. Подтверждённый `ready` без окна
/// остаётся кэшем: задача перепроверит аккаунт в своей фазе Probe.
/// `owner_blocked` (нужен вход или проверка безопасности): не греем вовсе, состояние остаётся
/// честным до явного задания (оно перепроверяет аккаунт само в фазе Probe).
/// Повторы после неудач идут с экспоненциальным backoff (`probe_backoff(failures)`).
/// Причина недоступности требует действия владельца (вход или проверка безопасности):
/// автоматически греть бессмысленно и похоже на бот-паттерн.
/// Пауза перед повтором прогрева после `failures` неудач подряд: 2 → 4 → 8 … мин, не более 30.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Phase {
  Probe,
  Read,
}

pub(crate) struct Media {
  pub(crate) declared: u64,
  pub(crate) received: u64,
  pub(crate) sequence: u64,
}

pub(crate) struct PublishContext {
  pub(crate) id: String,
  pub(crate) nonce: String,
  pub(crate) binding: Option<Value>,
}

impl From<&Job> for PublishContext {
  fn from(job: &Job) -> Self {
    Self {
      id: job.id.clone(),
      nonce: job.nonce.clone(),
      binding: job.binding.clone(),
    }
  }
}

#[derive(Default)]
pub(crate) struct TextPartState {
  pub(crate) next: u64,
  pub(crate) final_part: bool,
  pub(crate) bytes: usize,
  pub(crate) utf16: usize,
  pub(crate) fields: Option<Vec<(usize, usize)>>,
}

pub(crate) struct Job {
  pub(crate) id: String,
  pub(crate) nonce: String,
  pub(crate) operation: String,
  pub(crate) input: Value,
  pub(crate) job_id: String,
  pub(crate) expires: Instant,
  pub(crate) targets: Vec<Url>,
  pub(crate) target_index: usize,
  pub(crate) source_key: String,
  pub(crate) phase: Phase,
  pub(crate) probe_only: bool,
  pub(crate) canceled: bool,
  pub(crate) closing: bool,
  pub(crate) expected_account: Option<Value>,
  pub(crate) binding: Option<Value>,
  pub(crate) records: HashSet<String>,
  pub(crate) cursor_anchors: HashSet<String>,
  pub(crate) text_parts: HashMap<String, TextPartState>,
  pub(crate) observed_media: HashSet<String>,
  pub(crate) open_media: HashMap<String, Media>,
  pub(crate) media_bytes: u64,
  pub(crate) media_files: usize,
  pub(crate) limit: usize,
  pub(crate) page_start_count: usize,
  pub(crate) pages_read: usize,
  pub(crate) sources_read: HashSet<usize>,
  pub(crate) partial: bool,
  pub(crate) gaps: HashSet<String>,
  pub(crate) next_cursor: Option<String>,
  pub(crate) cursor: Option<Value>,
}

pub(crate) fn provider_name(value: &str) -> Result<&'static str, String> {
  match value {
    "x" => Ok("x"),
    "instagram" => Ok("instagram"),
    _ => Err("UNSUPPORTED_PROVIDER".into()),
  }
}

pub(crate) fn label(provider: &str) -> &'static str {
  if provider == "x" {
    "relay-research-x"
  } else {
    "relay-research-instagram"
  }
}

pub(crate) fn window_label(provider: &str) -> &'static str {
  if provider == "x" {
    "relay-research-window-x"
  } else {
    "relay-research-window-instagram"
  }
}

pub(crate) fn home(provider: &str) -> Url {
  Url::parse(if provider == "x" {
    "https://x.com/home"
  } else {
    "https://www.instagram.com/"
  })
  .expect("fixed URL")
}

pub(crate) fn first_party(provider: &str, url: &Url) -> bool {
  url.scheme() == "https"
    && url.port_or_known_default() == Some(443)
    && url.username().is_empty()
    && url.password().is_none()
    && match (provider, url.host_str()) {
      ("x", Some("x.com" | "www.x.com" | "twitter.com" | "www.twitter.com")) => true,
      ("instagram", Some("instagram.com" | "www.instagram.com")) => true,
      _ => false,
    }
}

pub(crate) fn canonical(provider: &str, text: &str) -> Result<Url, String> {
  if text.len() > 2048 || text.chars().any(char::is_control) {
    return Err("INVALID_SOURCE".into());
  }
  let mut url = Url::parse(text).map_err(|_| "INVALID_SOURCE")?;
  if !first_party(provider, &url) {
    return Err("INVALID_SOURCE".into());
  }
  url
    .set_host(Some(if provider == "x" {
      "x.com"
    } else {
      "www.instagram.com"
    }))
    .map_err(|_| "INVALID_SOURCE")?;
  url.set_fragment(None);
  url.set_query(None);
  if provider == "instagram" {
    if let Some(path) = instagram_post_path(url.path()) {
      url.set_path(&path);
    }
  }
  let path = url.path().trim_end_matches('/').to_string();
  url.set_path(if path.is_empty() { "/" } else { &path });
  Ok(url)
}

pub(crate) fn instagram_post_path(path: &str) -> Option<String> {
  let parts: Vec<_> = path.trim_matches('/').split('/').collect();
  let post = match parts.as_slice() {
    [kind, shortcode] => Some((*kind, *shortcode)),
    [handle, kind, shortcode]
      if handle_valid("instagram", &handle.to_ascii_lowercase())
        && !["p", "reel", "reels"].contains(&handle.to_ascii_lowercase().as_str()) =>
    {
      Some((*kind, *shortcode))
    }
    _ => None,
  }?;
  if !["p", "reel", "reels"].contains(&post.0)
    || post.1.is_empty()
    || post.1.len() > 128
    || !post
      .1
      .bytes()
      .all(|value| value.is_ascii_alphanumeric() || value == b'_' || value == b'-')
  {
    return None;
  }
  Some(format!(
    "/{}/{}",
    if post.0 == "reels" { "reel" } else { post.0 },
    post.1
  ))
}

pub(crate) fn source_url(provider: &str, operation: &str, value: &str) -> Result<Url, String> {
  let url = canonical(provider, value)?;
  let parts: Vec<_> = url.path().trim_matches('/').split('/').collect();
  let digits = |value: &str| {
    !value.is_empty() && value.len() <= 64 && value.bytes().all(|c| c.is_ascii_digit())
  };
  let valid = if operation == "read_thread" {
    if provider == "x" {
      (parts.len() == 2 && parts[0] == "messages"
        || parts.len() == 3 && parts[..2] == ["i", "chat"])
        && parts
          .last()
          .is_some_and(|part| !part.is_empty() && part.len() <= 128 && part.split('-').all(digits))
    } else {
      parts.len() == 3 && parts[..2] == ["direct", "t"] && digits(parts[2])
    }
  } else if provider == "x" {
    let post = parts.len() == 3
      && parts[1] == "status"
      && (parts[0] == "i" || handle_valid(provider, parts[0]))
      && digits(parts[2]);
    let article = parts.len() == 3
      && (["i", "articles"].as_slice() == &parts[..2]
        || ["i", "article"].as_slice() == &parts[..2]
        || handle_valid(provider, parts[0]) && parts[1] == "article")
      && digits(parts[2]);
    post || operation == "article" && article
  } else {
    parts.len() == 2
      && ["p", "reel", "reels"].contains(&parts[0])
      && !parts[1].is_empty()
      && parts[1].len() <= 128
      && parts[1]
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
  };
  if valid {
    Ok(url)
  } else {
    Err("UNSUPPORTED_SOURCE_PATH".into())
  }
}

pub(crate) fn bounded_integer(input: &Value, key: &str, fallback: u64, maximum: u64) -> Result<u64, String> {
  match input.get(key) {
    None => Ok(fallback),
    Some(value) => value
      .as_u64()
      .filter(|v| *v > 0 && *v <= maximum)
      .ok_or_else(|| "INVALID_INPUT".into()),
  }
}

pub(crate) fn targets(provider: &str, operation: &str, input: &Value) -> Result<Vec<Url>, String> {
  if ["profile", "channel_history", "chat_export"].contains(&operation) {
    return Ok(vec![channel_url(
      provider,
      input
        .get("channel")
        .and_then(Value::as_str)
        .ok_or("INVALID_INPUT")?,
    )?]);
  }
  if ["search", "discover"].contains(&operation) {
    let query = input
      .get("query")
      .and_then(Value::as_str)
      .filter(|v| !v.trim().is_empty() && v.len() <= 2048)
      .ok_or("INVALID_INPUT")?;
    let scope = input
      .get("scope")
      .and_then(Value::as_str)
      .unwrap_or(if operation == "discover" {
        "profiles"
      } else {
        "posts"
      });
    if provider == "instagram" {
      return match scope {
        "profiles" => Ok(vec![channel_url(provider, query)?]),
        "tags" => Ok(vec![channel_url(
          provider,
          &format!("#{}", query.trim_start_matches('#')),
        )?]),
        _ => Err("UNSUPPORTED_INSTAGRAM_KEYWORD_SEARCH_USE_PROFILES_OR_TAGS".into()),
      };
    }
    if !["profiles", "posts"].contains(&scope) {
      return Err("UNSUPPORTED_SEARCH_SCOPE".into());
    }
    let mut value = query.to_string();
    if let Some(channel) = input.get("channel").and_then(Value::as_str) {
      let profile = channel_url(provider, channel)?;
      value.push_str(&format!(" from:{}", profile.path().trim_matches('/')));
    }
    let mut url = home(provider);
    url.set_path("/search");
    url
      .query_pairs_mut()
      .append_pair("q", &value)
      .append_pair("f", if scope == "profiles" { "user" } else { "live" });
    return Ok(vec![url]);
  }
  if let Some(value) = input.get("url").and_then(Value::as_str) {
    if input.get("urls").is_some() {
      return Err("INVALID_INPUT".into());
    }
    return Ok(vec![source_url(provider, operation, value)?]);
  }
  let list = input
    .get("urls")
    .and_then(Value::as_array)
    .filter(|v| !v.is_empty() && v.len() <= 1000)
    .ok_or("INVALID_INPUT")?;
  if operation == "read_thread" {
    return Err("EXACT_THREAD_URL_REQUIRED".into());
  }
  list
    .iter()
    .map(|item| source_url(provider, operation, item.as_str().ok_or("INVALID_INPUT")?))
    .collect()
}

pub(crate) fn build_job(
  provider: &str,
  id: &str,
  nonce: &str,
  operation: &str,
  input: Value,
  job_id: &str,
  deadline: u64,
) -> Result<Job, String> {
  if id.is_empty()
    || id.len() > 128
    || nonce.len() < 16
    || nonce.len() > 128
    || job_id.len() > 128
    || deadline == 0
    || deadline > 300000
  {
    return Err("INVALID_INPUT".into());
  }
  let allowed = if provider == "x" {
    OPERATIONS_X
  } else {
    OPERATIONS_IG
  };
  if !allowed.contains(&operation) {
    return Err("UNSUPPORTED_OPERATION".into());
  }
  let object = input.as_object().ok_or("INVALID_INPUT")?;
  let keys = [
    "query",
    "channel",
    "scope",
    "url",
    "urls",
    "limit",
    "pageSize",
    "deadlineMs",
    "cursor",
    "includeMedia",
    "includeReplies",
    "exportFormats",
    "after",
    "before",
    "expectedAccount",
  ];
  if object.keys().any(|key| !keys.contains(&key.as_str())) {
    return Err("INVALID_INPUT".into());
  }
  let limit = bounded_integer(&input, "limit", 100, 1000)? as usize;
  bounded_integer(&input, "pageSize", 50, 100)?;
  bounded_integer(&input, "deadlineMs", deadline, 300000)?;
  for field in ["includeMedia", "includeReplies"] {
    if input.get(field).is_some_and(|v| !v.is_boolean()) {
      return Err("INVALID_INPUT".into());
    }
  }
  for field in ["after", "before"] {
    if input
      .get(field)
      .is_some_and(|v| v.as_u64().is_none_or(|time| time > 253402300799))
    {
      return Err("INVALID_INPUT".into());
    }
  }
  let targets = targets(provider, operation, &input)?;
  let mut key = input.clone();
  if let Some(object) = key.as_object_mut() {
    for field in [
      "limit",
      "pageSize",
      "deadlineMs",
      "cursor",
      "expectedAccount",
      "exportFormats",
      "includeMedia",
    ] {
      object.remove(field);
    }
  }
  let mut hasher = std::collections::hash_map::DefaultHasher::new();
  provider.hash(&mut hasher);
  operation.hash(&mut hasher);
  key.to_string().hash(&mut hasher);
  let source_key = format!("{:016x}", hasher.finish());
  let cursor = input
    .get("cursor")
    .map(|value| {
      let value = value
        .as_str()
        .filter(|v| v.len() <= 4096)
        .ok_or("INVALID_CURSOR")?;
      let cursor: Value = serde_json::from_str(value).map_err(|_| "INVALID_CURSOR")?;
      let object = cursor.as_object().ok_or("INVALID_CURSOR")?;
      if object.keys().any(|key| {
        ![
          "schemaVersion",
          "provider",
          "operation",
          "sourceKey",
          "accountEpoch",
          "targetIndex",
          "anchor",
          "offset",
        ]
        .contains(&key.as_str())
      }) || cursor
        .get("targetIndex")
        .is_some_and(|v| v.as_u64().is_none())
        || cursor
          .get("offset")
          .is_some_and(|v| v.as_u64().is_none_or(|v| v > 1000000))
        || cursor
          .get("accountEpoch")
          .and_then(Value::as_str)
          .is_none_or(|v| v.is_empty() || v.len() > 128)
      {
        return Err("INVALID_CURSOR");
      }
      if cursor.get("schemaVersion").and_then(Value::as_u64) != Some(1)
        || cursor.get("provider").and_then(Value::as_str) != Some(provider)
        || cursor.get("operation").and_then(Value::as_str) != Some(operation)
        || cursor.get("sourceKey").and_then(Value::as_str) != Some(source_key.as_str())
        || cursor
          .get("anchor")
          .is_some_and(|value| value.as_str().is_none_or(|v| v.len() > 2048))
      {
        return Err("CURSOR_SOURCE_MISMATCH");
      }
      Ok(cursor)
    })
    .transpose()
    .map_err(str::to_string)?;
  let target_index = cursor
    .as_ref()
    .and_then(|v| v.get("targetIndex"))
    .and_then(Value::as_u64)
    .unwrap_or(0) as usize;
  if target_index >= targets.len() {
    return Err("CURSOR_SOURCE_MISMATCH".into());
  }
  let expected_account = input.get("expectedAccount").cloned();
  if let Some(value) = &expected_account {
    if value.as_object().is_none_or(|map| map.len() != 2)
      || value
        .get("accountRef")
        .and_then(Value::as_str)
        .is_none_or(|v| v.is_empty() || v.len() > 128)
      || value
        .get("accountEpoch")
        .and_then(Value::as_str)
        .is_none_or(|v| v.is_empty() || v.len() > 128)
    {
      return Err("INVALID_ACCOUNT_BINDING".into());
    }
  }
  Ok(Job {
    id: id.into(),
    nonce: nonce.into(),
    operation: operation.into(),
    input,
    job_id: job_id.into(),
    expires: Instant::now() + Duration::from_millis(deadline),
    targets,
    target_index,
    source_key,
    phase: Phase::Probe,
    probe_only: false,
    canceled: false,
    closing: false,
    expected_account,
    binding: None,
    records: HashSet::new(),
    cursor_anchors: HashSet::new(),
    text_parts: HashMap::new(),
    observed_media: HashSet::new(),
    open_media: HashMap::new(),
    media_bytes: 0,
    media_files: 0,
    limit,
    page_start_count: 0,
    pages_read: 0,
    sources_read: HashSet::new(),
    partial: false,
    gaps: HashSet::new(),
    next_cursor: None,
    cursor,
  })
}

pub(crate) fn same_source(provider: &str, expected: &Url, actual: &Url) -> bool {
  if !first_party(provider, actual) {
    return false;
  }
  let normalized = canonical(provider, actual.as_str());
  let normalized_expected = canonical(provider, expected.as_str());
  let Ok(normalized_expected) = normalized_expected else {
    return false;
  };
  let expected_path = normalized_expected.path().trim_end_matches('/');
  let actual_path = normalized
    .as_ref()
    .map(|url| url.path().trim_end_matches('/'));
  if provider == "x"
    && ["/home", ""].contains(&expected_path)
    && actual_path.is_ok_and(|p| p == "/home" || p.is_empty())
  {
    return true;
  }
  if let Ok(path) = actual_path {
    let expected_parts: Vec<_> = expected_path.trim_matches('/').split('/').collect();
    let actual_parts: Vec<_> = path.trim_matches('/').split('/').collect();
    if provider == "x"
      && expected_parts.len() == 3
      && actual_parts.len() == 3
      && expected_parts[1] == "status"
      && actual_parts[1] == "status"
      && expected_parts[2] == actual_parts[2]
    {
      return true;
    }
    if provider == "instagram"
      && expected_parts.len() == 2
      && actual_parts.len() == 2
      && ["reel", "reels"].contains(&expected_parts[0])
      && ["reel", "reels"].contains(&actual_parts[0])
      && expected_parts[1] == actual_parts[1]
    {
      return true;
    }
  }
  if actual_path != Ok(expected_path) {
    return false;
  }
  if expected_path == "/search" {
    let get = |url: &Url, key: &str| {
      url
        .query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
    };
    return get(expected, "q") == get(actual, "q") && get(expected, "f") == get(actual, "f");
  }
  true
}

pub(crate) fn valid_no_progress_cursor(
  provider: &str,
  operation: &str,
  source_key: &str,
  account_epoch: &str,
  target_index: usize,
  original: Option<&Value>,
  event: &Value,
) -> bool {
  let Some(original) = original else {
    return false;
  };
  let Some(anchor) = original
    .get("anchor")
    .and_then(Value::as_str)
    .filter(|anchor| !anchor.is_empty() && anchor.len() <= 2048)
  else {
    return false;
  };
  let Some(offset) = original
    .get("offset")
    .and_then(Value::as_u64)
    .filter(|offset| *offset <= 1_000_000)
  else {
    return false;
  };
  let next = event
    .get("nextCursor")
    .and_then(Value::as_str)
    .filter(|cursor| cursor.len() <= 4096)
    .and_then(|cursor| serde_json::from_str::<Value>(cursor).ok());
  next.as_ref() == Some(original)
    && original.get("schemaVersion").and_then(Value::as_u64) == Some(1)
    && original.get("provider").and_then(Value::as_str) == Some(provider)
    && original.get("operation").and_then(Value::as_str) == Some(operation)
    && original.get("sourceKey").and_then(Value::as_str) == Some(source_key)
    && original.get("accountEpoch").and_then(Value::as_str) == Some(account_epoch)
    && original.get("targetIndex").and_then(Value::as_u64) == Some(target_index as u64)
    && original.get("offset").and_then(Value::as_u64) == Some(offset)
    && event.get("accessible").and_then(Value::as_bool) == Some(true)
    && event.get("count").and_then(Value::as_u64) == Some(0)
    && event.get("partial").and_then(Value::as_bool) == Some(true)
    && event.get("emptyProof").and_then(Value::as_bool) == Some(false)
    && event
      .get("resumeProof")
      .and_then(|proof| proof.get("anchor"))
      .and_then(Value::as_str)
      == Some(anchor)
    && event
      .get("resumeProof")
      .and_then(|proof| proof.get("anchorReached"))
      .and_then(Value::as_bool)
      == Some(true)
    && event
      .get("resumeProof")
      .and_then(|proof| proof.get("recordsObserved"))
      .and_then(Value::as_u64)
      .is_some_and(|count| count > 0 && count <= 20_000)
    && event
      .get("coverage")
      .and_then(|coverage| coverage.get("completeness"))
      .and_then(Value::as_str)
      == Some("partial")
    && event
      .get("coverage")
      .and_then(|coverage| coverage.get("unresolved"))
      .and_then(Value::as_array)
      .is_some_and(|gaps| {
        gaps
          .iter()
          .any(|gap| gap.as_str() == Some("cursor_no_progress"))
      })
}

pub(crate) fn page_error(value: &Value) -> &'static str {
  match value.get("code").and_then(Value::as_str) {
    Some("CANCELLED") => "CANCELLED",
    Some("DEADLINE") => "DEADLINE",
    Some("STALE_ACCOUNT") => "STALE_ACCOUNT",
    Some("SOURCE_CHANGED") => "SOURCE_CHANGED",
    Some("FRAME_TOO_LARGE") => "FRAME_TOO_LARGE",
    Some("REPLY_TRANSPORT_UNAVAILABLE") => "REPLY_TRANSPORT_UNAVAILABLE",
    Some("DOM_SOURCE_UNAVAILABLE") => "DOM_SOURCE_UNAVAILABLE",
    Some("DOM_SOURCE_UNSUPPORTED") => "DOM_SOURCE_UNSUPPORTED",
    Some("RATE_LIMITED") => "RATE_LIMITED",
    Some("ACCESS_DENIED") => "ACCESS_DENIED",
    Some("SOURCE_UNAVAILABLE") => "SOURCE_UNAVAILABLE",
    Some("THREAD_DOM_UNSUPPORTED") => "THREAD_DOM_UNSUPPORTED",
    Some("ARTICLE_DOM_UNSUPPORTED") => "ARTICLE_DOM_UNSUPPORTED",
    Some("MEDIA_SIZE_CHANGED") => "MEDIA_SIZE_CHANGED",
    Some("TIMESTAMP_FILTER_UNSUPPORTED") => "TIMESTAMP_FILTER_UNSUPPORTED",
    Some("CURSOR_ANCHOR_NOT_FOUND") => "CURSOR_ANCHOR_NOT_FOUND",
    Some("TEXT_LIMIT") => "TEXT_LIMIT",
    _ => "EXTRACTION_FAILED",
  }
}

pub(crate) fn coverage_scope(operation: &str) -> &'static str {
  match operation {
    "discover" | "search" => "platform_search",
    "profile" => "profile",
    "read_thread" => "thread",
    "article" => "article",
    "channel_history" | "chat_export" => "channel",
    _ => "post",
  }
}

pub(crate) fn probe_failure_reason(code: &str) -> &'static str {
  match code {
    "DEADLINE" | "DEADLINE_EXCEEDED" => "DOM_ACCOUNT_PROBE_TIMEOUT",
    "RESEARCH_WINDOW_UNAVAILABLE" => "RESEARCH_WINDOW_UNAVAILABLE",
    "SERVICE_ENVIRONMENT_UNAVAILABLE" => "SERVICE_ENVIRONMENT_UNAVAILABLE",
    "EXISTING_SERVICE_ENVIRONMENT_REQUIRED" => "EXISTING_SERVICE_ENVIRONMENT_REQUIRED",
    "SERVICE_ENVIRONMENT_SHARING_UNAVAILABLE" => "SERVICE_ENVIRONMENT_SHARING_UNAVAILABLE",
    "RESEARCH_VIEW_HIDE_FAILED" => "RESEARCH_VIEW_HIDE_FAILED",
    "RESEARCH_NAVIGATION_FAILED" => "RESEARCH_NAVIGATION_FAILED",
    "RESEARCH_SCRIPT_UNAVAILABLE" => "RESEARCH_SCRIPT_UNAVAILABLE",
    "RESEARCH_DISPATCH_UNAVAILABLE" => "RESEARCH_DISPATCH_UNAVAILABLE",
    "REPLY_TRANSPORT_UNAVAILABLE" => "REPLY_TRANSPORT_UNAVAILABLE",
    _ => "DOM_ACCOUNT_PROBE_FAILED",
  }
}

pub(crate) fn probe_backoff(failures: u32) -> Duration {
  let shift = failures.saturating_sub(1).min(8);
  (PROBE_RETRY * (1u32 << shift)).min(PROBE_RETRY_MAX)
}

pub(crate) fn owner_action_required(state: &str, reason: &str) -> bool {
  matches!(state, "auth_required" | "challenge_required")
    || matches!(
      reason,
      "SESSION_NOT_AVAILABLE_IN_RESEARCH_VIEW" | "CHALLENGE_REQUIRED"
    )
}

pub(crate) fn probe_due(
  view_exists: bool,
  active: bool,
  queued: usize,
  since_probe: Option<Duration>,
  ready: bool,
  owner_blocked: bool,
  failures: u32,
) -> bool {
  if active || queued != 0 || owner_blocked {
    return false;
  }
  if view_exists {
    let wait = if failures > 0 {
      PROBE_INTERVAL.max(probe_backoff(failures))
    } else {
      PROBE_INTERVAL
    };
    return since_probe.is_none_or(|elapsed| elapsed > wait);
  }
  !ready && since_probe.is_none_or(|elapsed| elapsed > probe_backoff(failures))
}

pub(crate) fn service_ready_reinit(state: &str, reason: &str, active: bool) -> bool {
  !active && owner_action_required(state, reason)
}

pub(crate) fn idle_close_due(active: bool, queued: usize, closing: bool, idle: Duration) -> bool {
  !active && queued == 0 && !closing && idle >= IDLE_CLOSE
}

pub(crate) fn media_allowed(provider: &str, source: &str) -> bool {
  let Ok(url) = Url::parse(source) else {
    return false;
  };
  if url.scheme() != "https"
    || url.port_or_known_default() != Some(443)
    || !url.username().is_empty()
    || url.password().is_some()
  {
    return false;
  }
  let Some(host) = url.host_str() else {
    return false;
  };
  if provider == "x" {
    ["pbs.twimg.com", "video.twimg.com"].contains(&host)
  } else {
    host.ends_with(".cdninstagram.com") || host.ends_with(".fbcdn.net")
  }
}

pub(crate) fn decoded_size(value: &str) -> Result<u64, String> {
  if value.is_empty() || value.len() > 65536 || value.len() % 4 != 0 {
    return Err("INVALID_MEDIA_CHUNK".into());
  }
  let padding = value.bytes().rev().take_while(|c| *c == b'=').count();
  if padding > 2
    || !value[..value.len() - padding]
      .bytes()
      .all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/')
  {
    return Err("INVALID_MEDIA_CHUNK".into());
  }
  Ok((value.len() / 4 * 3 - padding) as u64)
}

pub(crate) fn text_field_ranges(value: &Value) -> Result<Vec<(usize, usize)>, String> {
  let fields = value
    .as_object()
    .filter(|v| !v.is_empty() && v.len() <= 5)
    .ok_or("INVALID_TEXT_FIELDS")?;
  let mut ranges = Vec::new();
  for (field, range) in fields {
    if !["text", "caption", "description", "observedText", "title"].contains(&field.as_str()) {
      return Err("INVALID_TEXT_FIELDS".into());
    }
    let range = range
      .as_object()
      .filter(|v| v.len() == 2)
      .ok_or("INVALID_TEXT_FIELDS")?;
    let offset = range
      .get("offset")
      .and_then(Value::as_u64)
      .filter(|v| *v <= 4 * 1024 * 1024)
      .ok_or("INVALID_TEXT_FIELDS")? as usize;
    let length = range
      .get("length")
      .and_then(Value::as_u64)
      .filter(|v| *v <= 4 * 1024 * 1024)
      .ok_or("INVALID_TEXT_FIELDS")? as usize;
    if offset + length > 4 * 1024 * 1024 {
      return Err("INVALID_TEXT_FIELDS".into());
    }
    ranges.push((offset, offset + length));
  }
  ranges.sort_unstable();
  ranges.dedup();
  let mut end = 0;
  for &(start, next) in &ranges {
    if start < end || start - end > 1 || end == 0 && start != 0 {
      return Err("INVALID_TEXT_FIELDS".into());
    }
    end = next;
  }
  Ok(ranges)
}

pub(crate) fn validate_text_ranges(
  ranges: &[(usize, usize)],
  text: &str,
  offset: usize,
  final_part: bool,
) -> Result<usize, String> {
  let mut position = offset;
  for ch in text.chars() {
    let length = ch.len_utf16();
    if length == 2
      && ranges
        .iter()
        .any(|&(start, end)| start == position + 1 || end == position + 1)
    {
      return Err("INVALID_TEXT_FIELDS".into());
    }
    let mut previous_end = 0;
    for &(start, end) in ranges {
      if start > previous_end && position == previous_end && ch != '\n' {
        return Err("INVALID_TEXT_FIELDS".into());
      }
      previous_end = end;
    }
    position += length;
  }
  if final_part && ranges.last().map(|range| range.1) != Some(position) {
    return Err("INVALID_TEXT_FIELDS".into());
  }
  Ok(position)
}

pub(crate) fn handle_valid(provider: &str, value: &str) -> bool {
  let limit = if provider == "x" { 15 } else { 30 };
  !value.is_empty()
    && value.len() <= limit
    && value
      .chars()
      .all(|c| c.is_ascii_alphanumeric() || c == '_' || provider == "instagram" && c == '.')
    && ![
      "home", "search", "explore", "reels", "accounts", "direct", "messages", "i", "settings",
      "login",
    ]
    .contains(&value)
}

pub(crate) fn channel_url(provider: &str, channel: &str) -> Result<Url, String> {
  if provider == "instagram" && channel.starts_with('#') {
    let tag = &channel[1..];
    if tag.is_empty()
      || tag.chars().count() > 100
      || !tag.chars().all(|c| c.is_alphanumeric() || c == '_')
    {
      return Err("INVALID_SOURCE".into());
    }
    let mut url = home(provider);
    url.set_path(&format!("/explore/tags/{tag}"));
    return Ok(url);
  }
  if channel.starts_with("https://") {
    let url = canonical(provider, channel)?;
    let parts: Vec<_> = url.path().trim_matches('/').split('/').collect();
    if parts.len() == 1 && handle_valid(provider, parts[0])
      || provider == "instagram"
        && parts.len() == 3
        && parts[..2] == ["explore", "tags"]
        && parts[2]
          .chars()
          .all(|c| c.is_alphanumeric() || c == '_' || c == '%')
    {
      return Ok(url);
    }
    return Err("UNSUPPORTED_SOURCE_PATH".into());
  }
  let handle = channel.trim_start_matches('@');
  if !handle_valid(provider, handle) {
    return Err("INVALID_SOURCE".into());
  }
  let mut url = home(provider);
  url.set_path(&format!("/{handle}"));
  Ok(url)
}

