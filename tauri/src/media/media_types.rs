use std::path::PathBuf;
use std::sync::{
  Arc, OnceLock,
  atomic::AtomicBool,
};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::fs_guard::OwnedDirectory;

pub(crate) const MAX_SAVED_FILE_BYTES: usize = 4 * 1024 * 1024 * 1024;
pub(crate) const MAX_MEDIA_DIMENSION: u32 = 1_000_000;
pub(crate) const MAX_MEDIA_ITEMS: usize = 10;
pub(crate) const MAX_SEND_ITEMS: usize = 16;

static CANCEL_CAPTURE_HOOK: OnceLock<fn(&str)> = OnceLock::new();
static RELEASE_STAGE_HOOK: OnceLock<fn(&str)> = OnceLock::new();

pub(crate) fn register_cancel_capture_hook(handler: fn(&str)) {
  let _ = CANCEL_CAPTURE_HOOK.set(handler);
}

pub(crate) fn notify_cancel_detached_capture(request_id: &str) {
  if let Some(handler) = CANCEL_CAPTURE_HOOK.get() {
    handler(request_id);
  }
}

pub(crate) fn register_release_stage_hook(handler: fn(&str)) {
  let _ = RELEASE_STAGE_HOOK.set(handler);
}

pub(crate) fn notify_release_stage_request(request_id: &str) {
  if let Some(handler) = RELEASE_STAGE_HOOK.get() {
    handler(request_id);
  }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FileResult {
  pub(crate) file_path: PathBuf,
  pub(crate) metadata: FileMetadata,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FileMetadata {
  pub(crate) index: usize,
  pub(crate) name: String,
  pub(crate) mime_type: String,
  pub(crate) size: u64,
  #[serde(default)]
  pub(crate) width: Option<u32>,
  #[serde(default)]
  pub(crate) height: Option<u32>,
}

pub(crate) struct StageSource {
  pub(crate) directory: OwnedDirectory,
  pub(crate) file: FileResult,
  pub(crate) cancel: Arc<AtomicBool>,
  pub(crate) deadline: Instant,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MediaOperationKind {
  Save,
  Send,
  Download,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MediaOperationService {
  X,
  Instagram,
  Telegram,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MediaOperationMode {
  Link,
  Media,
  File,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MediaOperationStage {
  Queued,
  Resolving,
  Downloading,
  Writing,
  Preparing,
  Sending,
  Cancelling,
  Completed,
  Failed,
  Cancelled,
  Interrupted,
  Uncertain,
}

impl MediaOperationStage {
  pub(crate) fn is_terminal(self) -> bool {
    matches!(
      self,
      Self::Completed | Self::Failed | Self::Cancelled | Self::Interrupted | Self::Uncertain
    )
  }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MediaOperationFile {
  pub path: PathBuf,
  pub file_name: String,
  pub mime_type: String,
  pub size: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub width: Option<u32>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub height: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MediaMetadata {
  pub file_name: String,
  pub mime_type: String,
  pub size: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub width: Option<u32>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub height: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MediaOperationSend {
  pub account_id: String,
  pub peer_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub thread_id: Option<String>,
  pub recipient_name: String,
  pub confirmed: usize,
  pub total: usize,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub random_ids: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub fingerprints: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MediaOperationProgress {
  pub loaded: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub total: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub index: Option<usize>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub count: Option<usize>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MediaOperation {
  pub id: String,
  pub attempt: u32,
  pub revision: u64,
  pub kind: MediaOperationKind,
  pub service: MediaOperationService,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub source_url: Option<String>,
  pub stage: MediaOperationStage,
  pub created_at: u64,
  pub updated_at: u64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub completed_at: Option<u64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub file_name: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub item_count: Option<usize>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub mode: Option<MediaOperationMode>,
  pub files: Vec<MediaOperationFile>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub media: Vec<MediaMetadata>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub send: Option<MediaOperationSend>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub journal_warning: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub progress: Option<MediaOperationProgress>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct NewMediaOperation {
  pub id: String,
  pub kind: MediaOperationKind,
  pub service: MediaOperationService,
  pub source_url: Option<String>,
  pub file_name: Option<String>,
  pub item_count: Option<usize>,
  pub mode: Option<MediaOperationMode>,
  pub send: Option<MediaOperationSend>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MediaOperationPatch {
  pub stage: Option<MediaOperationStage>,
  pub progress: Option<MediaOperationProgress>,
  pub error: Option<String>,
  pub confirmed: Option<usize>,
  pub total: Option<usize>,
  pub random_ids: Option<Vec<String>>,
  pub fingerprints: Option<Vec<String>>,
  pub source_url: Option<String>,
  pub file_name: Option<String>,
  pub media: Option<Vec<MediaMetadata>>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum MediaOperationAction {
  Register {
    operation: NewMediaOperation,
  },
  Update {
    id: String,
    attempt: u32,
    revision: u64,
    patch: MediaOperationPatch,
  },
  Cancel {
    id: String,
  },
  Retry {
    id: String,
    #[serde(rename = "accountId")]
    account_id: Option<String>,
  },
  Remove {
    id: String,
  },
  Clear,
  Lock {
    #[serde(rename = "isLocked")]
    is_locked: bool,
  },
  Open {
    id: String,
    index: Option<usize>,
  },
  CopyFile {
    id: String,
    index: Option<usize>,
  },
  Reveal {
    id: String,
    index: Option<usize>,
  },
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MediaOperationsSnapshot {
  pub operations: Vec<MediaOperation>,
  pub is_locked: bool,
  pub epoch: u64,
  /// Код ошибки чтения, из-за которой нечитаемый журнал был отложен в карантин при старте.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub journal_notice: Option<String>,
}

pub(crate) fn is_decimal(value: &str, signed: bool) -> bool {
  let digits = if signed {
    value.strip_prefix('-').unwrap_or(value)
  } else {
    value
  };
  !digits.is_empty()
    && digits.len() <= 24
    && !digits.starts_with('0')
    && digits.bytes().all(|character| character.is_ascii_digit())
}

pub(crate) fn parse_service(value: &str) -> Result<MediaOperationService, String> {
  match value {
    "x" => Ok(MediaOperationService::X),
    "instagram" => Ok(MediaOperationService::Instagram),
    "telegram" => Ok(MediaOperationService::Telegram),
    _ => Err("MEDIA_INPUT_DENIED".into()),
  }
}

pub(crate) fn validate_source_url(service: MediaOperationService, value: &str) -> Result<(), String> {
  let parsed = url::Url::parse(value).map_err(|_| "MEDIA_SOURCE_DENIED")?;
  if value.len() > 2048
    || value
      .chars()
      .any(|character| character <= ' ' || matches!(character, '\\' | '%'))
    || value.split('/').any(|part| part == "." || part == "..")
    || parsed.scheme() != "https"
    || !parsed.username().is_empty()
    || parsed.password().is_some()
    || parsed.port().is_some()
    || parsed.query().is_some()
    || parsed.fragment().is_some()
  {
    return Err("MEDIA_SOURCE_DENIED".into());
  }
  let path = parsed
    .path()
    .strip_prefix('/')
    .ok_or("MEDIA_SOURCE_DENIED")?;
  let segments: Vec<_> = path.strip_suffix('/').unwrap_or(path).split('/').collect();
  let is_slug = |value: &str| {
    !value.is_empty()
      && value.len() <= 128
      && value
        .bytes()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, b'_' | b'-'))
  };
  let is_id = |value: &str| is_decimal(value, false);
  let valid = match service {
    MediaOperationService::X => {
      matches!(
        parsed.host_str(),
        Some("x.com" | "twitter.com" | "www.x.com" | "www.twitter.com" | "mobile.twitter.com")
      ) && segments.len() == 3
        && is_slug(segments[0])
        && segments[1] == "status"
        && is_id(segments[2])
    }
    MediaOperationService::Instagram => {
      matches!(
        parsed.host_str(),
        Some("instagram.com" | "www.instagram.com")
      ) && segments.len() == 2
        && matches!(segments[0], "p" | "reel" | "reels" | "tv")
        && is_slug(segments[1])
    }
    MediaOperationService::Telegram => {
      parsed.host_str() == Some("t.me")
        && ((segments.len() == 2 && is_slug(segments[0]) && is_id(segments[1]))
          || (segments.len() == 3
            && segments[0] == "c"
            && is_id(segments[1])
            && is_id(segments[2])))
    }
  };
  if !valid {
    return Err("MEDIA_SOURCE_DENIED".into());
  }
  Ok(())
}

pub(crate) fn canonicalize_source_url(service: MediaOperationService, value: &str) -> Result<String, String> {
  validate_source_url(service, value)?;
  if service == MediaOperationService::Telegram {
    return Ok(value.to_string());
  }
  let canonical = crate::fs_guard::canonicalize_media_url(value)?;
  validate_source_url(service, &canonical)?;
  Ok(canonical)
}

pub(crate) fn validate_media_packet(
  output: &[u8],
  index: usize,
  maximum: usize,
) -> Result<(), String> {
  if output.len() < 8 || &output[..4] != b"ERMS" {
    return Err("MEDIA_PARTIAL_BODY".into());
  }
  let header_length = u32::from_le_bytes(output[4..8].try_into().unwrap()) as usize;
  if header_length > 1024
    || output.len() <= 8 + header_length
    || output.len() > maximum + header_length + 8
  {
    return Err("MEDIA_TOO_LARGE".into());
  }
  let header: serde_json::Value =
    serde_json::from_slice(&output[8..8 + header_length]).map_err(|_| "MEDIA_PARTIAL_BODY")?;
  if header["index"].as_u64() != Some(index as u64)
    || header["size"].as_u64() != Some((output.len() - 8 - header_length) as u64)
  {
    return Err("MEDIA_PARTIAL_BODY".into());
  }
  let mime = header["mimeType"]
    .as_str()
    .ok_or("MEDIA_FORMAT_UNSUPPORTED")?;
  if !matches!(
    mime,
    "image/jpeg" | "image/png" | "image/gif" | "image/webp" | "video/mp4" | "video/webm"
  ) {
    return Err("MEDIA_FORMAT_UNSUPPORTED".into());
  }
  let name = header["name"].as_str().ok_or("MEDIA_FORMAT_UNSUPPORTED")?;
  if name.is_empty() || name.len() > 96
    || !name
      .chars()
      .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '.')
    || name.contains("..")
  {
    return Err("MEDIA_FORMAT_UNSUPPORTED".into());
  }
  Ok(())
}
