use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::Read;
use std::path::Path;

const MAX_STICKER_BYTES: u64 = 256_000;
const MAX_EMOJI_BYTES: u64 = 65_536;
const MAX_ITEMS: usize = 12;
const INVALID_INPUT: &str = "INVALID_INPUT";
const INVALID_UPLOAD: &str = "STICKER_UPLOAD_INVALID";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
  sticker_pack: StickerPack,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
  Get,
  Create,
  Add,
  Replace,
  Rename,
  Delete,
  ProfileStatusGet,
  ProfileStatusSet,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
  Sticker,
  Emoji,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct StickerPack {
  action: Action,
  short_name: String,
  kind: Option<Kind>,
  title: Option<String>,
  upload_key: Option<String>,
  items: Option<Vec<Item>>,
  emoji: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
  bytes: u64,
  w: u64,
  h: u64,
  duration: f64,
  sha256: String,
  emoji: String,
}

fn bounded_text(text: &str, max_units: usize) -> bool {
  !text.trim().is_empty()
    && text.encode_utf16().count() <= max_units
    && !text.chars().any(char::is_control)
}

impl StickerPack {
  pub(super) fn parse(input: &Value) -> Result<Self, &'static str> {
    let pack_value = input.get("stickerPack").ok_or(INVALID_INPUT)?;
    if ["kind", "title", "uploadKey", "items", "emoji"]
      .iter()
      .any(|field| pack_value.get(field).is_some_and(Value::is_null))
    {
      return Err(INVALID_INPUT);
    }
    let Input { sticker_pack: pack } = Input::deserialize(input).map_err(|_| INVALID_INPUT)?;
    if pack.short_name.len() > 64
      || !pack
        .short_name
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
      || !pack
        .short_name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
      || pack.short_name.contains("__")
    {
      return Err(INVALID_INPUT);
    }
    if pack.is_profile_status() {
      if pack.kind.is_some()
        || pack.title.is_some()
        || pack.upload_key.is_some()
        || pack.items.is_some()
        || !pack
          .emoji
          .as_deref()
          .is_some_and(|emoji| bounded_text(emoji, 48))
      {
        return Err(INVALID_INPUT);
      }
      return Ok(pack);
    }
    if pack.emoji.is_some() {
      return Err(INVALID_INPUT);
    }
    let has_title = matches!(pack.action, Action::Create | Action::Rename);
    if has_title != pack.title.is_some()
      || pack
        .title
        .as_deref()
        .is_some_and(|title| !bounded_text(title, 64) || title != title.trim())
    {
      return Err(INVALID_INPUT);
    }
    if matches!(pack.action, Action::Create | Action::Add | Action::Replace) {
      let Some(kind) = pack.kind.as_ref() else {
        return Err(INVALID_INPUT);
      };
      if !pack
        .upload_key
        .as_deref()
        .is_some_and(crate::research::spool::valid_key)
      {
        return Err(INVALID_INPUT);
      }
      let items = pack.items.as_deref().ok_or(INVALID_INPUT)?;
      let max_items = if matches!(pack.action, Action::Replace) {
        1
      } else {
        MAX_ITEMS
      };
      if items.is_empty()
        || items.len() > max_items
        || !items.iter().all(|item| item.valid(kind))
      {
        return Err(INVALID_INPUT);
      }
    } else if pack.upload_key.is_some() || pack.items.is_some() {
      return Err(INVALID_INPUT);
    }
    Ok(pack)
  }

  pub(super) fn is_profile_status(&self) -> bool {
    matches!(
      self.action,
      Action::ProfileStatusGet | Action::ProfileStatusSet
    )
  }

  pub(super) fn is_delete(&self) -> bool {
    matches!(self.action, Action::Delete)
  }

  pub(super) fn hydrate(self, state_root: &Path, input: &mut Value) -> Result<(), &'static str> {
    let Some((key, (kind, items))) = self.upload_key.zip(self.kind.zip(self.items)) else {
      return Ok(());
    };
    let uploads = state_root.join("sticker-uploads");
    let job = uploads.join(key);
    // Открытые дескрипторы каталогов Windows блокируют их подмену до конца чтения.
    let _root_handle = open_plain(state_root, true)?;
    let _uploads_handle = open_plain(&uploads, true)?;
    let _job_handle = open_plain(&job, true)?;
    let data = items
      .iter()
      .enumerate()
      .map(|(index, item)| item.read(&job.join(format!("{index}.webm")), &kind))
      .collect::<Result<Vec<_>, _>>()?;
    let pack = input["stickerPack"].as_object_mut().ok_or(INVALID_INPUT)?;
    pack.remove("uploadKey");
    let descriptors = pack
      .get_mut("items")
      .and_then(Value::as_array_mut)
      .ok_or(INVALID_INPUT)?;
    for (descriptor, bytes) in descriptors.iter_mut().zip(data) {
      descriptor["data"] = json!(STANDARD.encode(bytes));
    }
    Ok(())
  }
}

pub(super) fn record_fields_valid(record: &Value, profile_status: bool, deleted: bool) -> bool {
  if record.get("profileStatus").is_some() != profile_status
    || record.get("deleted").is_some() != deleted
  {
    return false;
  }
  record.as_object().is_some_and(|fields| {
    fields.iter().all(|(key, value)| match key.as_str() {
      "type" | "id" | "title" | "shortName" | "kind" | "count" | "owned" | "link" => true,
      "deleted" => {
        value.as_bool() == Some(true) && record.get("owned").and_then(Value::as_bool) == Some(true)
      }
      "profileStatus" => value.as_object().is_some_and(|status| {
        status.len() == 2
          && status
            .get("emoji")
            .and_then(Value::as_str)
            .is_some_and(|emoji| bounded_text(emoji, 48))
          && status.get("active").and_then(Value::as_bool).is_some()
      }),
      _ => false,
    })
  })
}

fn max_bytes_for_kind(kind: &Kind) -> u64 {
  match kind {
    Kind::Emoji => MAX_EMOJI_BYTES,
    Kind::Sticker => MAX_STICKER_BYTES,
  }
}

impl Item {
  fn valid(&self, kind: &Kind) -> bool {
    (1..=max_bytes_for_kind(kind)).contains(&self.bytes)
      && (1..=512).contains(&self.w)
      && (1..=512).contains(&self.h)
      && self.duration > 0.0
      && self.duration <= 3.0
      && self.sha256.len() == 64
      && self
        .sha256
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
      && bounded_text(&self.emoji, 48)
  }

  fn read(&self, path: &Path, kind: &Kind) -> Result<Vec<u8>, &'static str> {
    let file = open_plain(path, false)?;
    let metadata = file.metadata().map_err(|_| INVALID_UPLOAD)?;
    if metadata.len() != self.bytes
      || self.bytes > max_bytes_for_kind(kind)
      || !has_one_link(&file, &metadata)
    {
      return Err(INVALID_UPLOAD);
    }
    let mut data = Vec::with_capacity(self.bytes as usize);
    file
      .take(self.bytes + 1)
      .read_to_end(&mut data)
      .map_err(|_| INVALID_UPLOAD)?;
    if data.len() as u64 != self.bytes || format!("{:x}", Sha256::digest(&data)) != self.sha256 {
      return Err(INVALID_UPLOAD);
    }
    Ok(data)
  }
}

fn plain(metadata: &Metadata, directory: bool) -> bool {
  #[cfg(windows)]
  {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
      return false;
    }
  }
  if directory {
    metadata.is_dir()
  } else {
    metadata.is_file()
  }
}

fn open_plain(path: &Path, directory: bool) -> Result<File, &'static str> {
  if !fs::symlink_metadata(path).is_ok_and(|metadata| plain(&metadata, directory)) {
    return Err(INVALID_UPLOAD);
  }
  let mut options = OpenOptions::new();
  options.read(true);
  #[cfg(windows)]
  {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_SHARE_READ: u32 = 1;
    options.share_mode(FILE_SHARE_READ);
    if directory {
      options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
    } else {
      options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
  }
  let file = options.open(path).map_err(|_| INVALID_UPLOAD)?;
  if !file
    .metadata()
    .is_ok_and(|metadata| plain(&metadata, directory))
  {
    return Err(INVALID_UPLOAD);
  }
  Ok(file)
}

#[cfg(windows)]
fn has_one_link(file: &File, _metadata: &Metadata) -> bool {
  use std::ffi::c_void;
  use std::os::windows::io::AsRawHandle;

  #[repr(C)]
  #[derive(Default)]
  struct FileStandardInfo {
    allocation_size: i64,
    end_of_file: i64,
    number_of_links: u32,
    delete_pending: u8,
    directory: u8,
  }
  #[link(name = "kernel32")]
  unsafe extern "system" {
    fn GetFileInformationByHandleEx(
      handle: *mut c_void,
      information_class: i32,
      information: *mut FileStandardInfo,
      size: u32,
    ) -> i32;
  }
  const FILE_STANDARD_INFO: i32 = 1;
  let mut info = FileStandardInfo::default();
  let ok = unsafe {
    GetFileInformationByHandleEx(
      file.as_raw_handle(),
      FILE_STANDARD_INFO,
      &mut info,
      size_of::<FileStandardInfo>() as u32,
    )
  };
  ok != 0 && info.number_of_links == 1 && info.delete_pending == 0
}

#[cfg(unix)]
fn has_one_link(_file: &File, metadata: &Metadata) -> bool {
  use std::os::unix::fs::MetadataExt;
  metadata.nlink() == 1
}

#[cfg(test)]
mod tests {
  use super::*;

  const KEY: &str = "e1860c10ccfb59c785c9440d5cca3d01";

  fn add(data: &[u8]) -> Value {
    json!({
      "stickerPack": {
        "action": "add", "shortName": "Example_video", "kind": "sticker", "uploadKey": KEY,
        "items": [{ "bytes": data.len(), "w": 512, "h": 512, "duration": 2.5,
          "sha256": format!("{:x}", Sha256::digest(data)), "emoji": "😀" }]
      }
    })
  }

  #[test]
  fn get_rename_and_delete_do_not_read_the_upload_directory() {
    let root = tempfile::tempdir().unwrap();
    for mut input in [
      json!({"stickerPack": {"action": "get", "shortName": "Example_video"}}),
      json!({"stickerPack": {"action": "delete", "shortName": "Example_video"}}),
      json!({"stickerPack": {"action": "rename", "shortName": "Example_video", "title": "New title"}}),
    ] {
      let original = input.clone();
      StickerPack::parse(&input)
        .unwrap()
        .hydrate(root.path(), &mut input)
        .unwrap();
      assert_eq!(input, original);
    }
  }

  #[test]
  fn profile_status_requires_only_slug_and_bounded_emoji() {
    let root = tempfile::tempdir().unwrap();
    for action in ["profile_status_get", "profile_status_set"] {
      let mut input = json!({
        "stickerPack": {"action": action, "shortName": "Example_emoji", "emoji": "🔥"}
      });
      let original = input.clone();
      let pack = StickerPack::parse(&input).unwrap();
      assert!(pack.is_profile_status());
      pack.hydrate(root.path(), &mut input).unwrap();
      assert_eq!(input, original);
      for (field, value) in [
        ("kind", json!("emoji")),
        ("title", json!("Title")),
        ("uploadKey", json!(KEY)),
        ("items", json!([])),
        ("emoji", json!(null)),
        ("emoji", json!("🔥\n")),
        ("emoji", json!("🔥".repeat(25))),
      ] {
        let mut invalid = input.clone();
        invalid["stickerPack"][field] = value;
        assert_eq!(
          StickerPack::parse(&invalid).err(),
          Some(INVALID_INPUT),
          "{action}: {field}"
        );
      }
      input["stickerPack"]
        .as_object_mut()
        .unwrap()
        .remove("emoji");
      assert_eq!(StickerPack::parse(&input).err(), Some(INVALID_INPUT));
    }
    let get_with_emoji = json!({
      "stickerPack": {"action": "get", "shortName": "Example_emoji", "emoji": "🔥"}
    });
    assert_eq!(
      StickerPack::parse(&get_with_emoji).err(),
      Some(INVALID_INPUT)
    );
  }

  #[test]
  fn profile_status_record_requires_the_expected_bounded_shape() {
    let mut record =
      json!({"type":"telegram.sticker_pack", "profileStatus":{"emoji":"🔥", "active":true}});
    assert!(record_fields_valid(&record, true, false));
    assert!(!record_fields_valid(&record, false, false));
    record["profileStatus"]["data"] = json!("extra");
    assert!(!record_fields_valid(&record, true, false));
    record["profileStatus"] = json!({"emoji": "🔥", "active": "true"});
    assert!(!record_fields_valid(&record, true, false));
    record.as_object_mut().unwrap().remove("profileStatus");
    assert!(!record_fields_valid(&record, true, false));
    assert!(record_fields_valid(&record, false, false));
  }

  #[test]
  fn delete_records_require_owned_set_and_confirmed_deletion() {
    let mut record = json!({"type":"telegram.sticker_pack", "owned":true, "deleted":true});
    assert!(record_fields_valid(&record, false, true));
    assert!(!record_fields_valid(&record, false, false));

    record["owned"] = json!(false);
    assert!(!record_fields_valid(&record, false, true));
    record["owned"] = json!(true);
    record["deleted"] = json!(false);
    assert!(!record_fields_valid(&record, false, true));
    record.as_object_mut().unwrap().remove("deleted");
    assert!(!record_fields_valid(&record, false, true));
  }

  #[test]
  fn replace_requires_one_staged_item() {
    let mut input = add(b"bytes");
    input["stickerPack"]["action"] = json!("replace");
    assert!(StickerPack::parse(&input).is_ok());
    let item = input["stickerPack"]["items"][0].clone();
    input["stickerPack"]["items"] = json!([item.clone(), item]);
    assert_eq!(StickerPack::parse(&input).err(), Some(INVALID_INPUT));
  }

  #[test]
  fn rejects_unsafe_descriptors_before_reading() {
    let input = add(b"bytes");
    for (path, value) in [
      ("/stickerPack/uploadKey", json!("../outside")),
      ("/stickerPack/items/0/bytes", json!(MAX_STICKER_BYTES + 1)),
      ("/stickerPack/items/0/duration", json!(3.1)),
      ("/stickerPack/shortName", json!("../../outside")),
      ("/stickerPack/action", json!("get")),
      ("/stickerPack/kind", Value::Null),
      (
        "/stickerPack/items",
        json!(vec![
          input["stickerPack"]["items"][0].clone();
          MAX_ITEMS + 1
        ]),
      ),
    ] {
      let mut invalid = input.clone();
      *invalid.pointer_mut(path).unwrap() = value;
      assert_eq!(
        StickerPack::parse(&invalid).err(),
        Some(INVALID_INPUT),
        "{path}"
      );
    }
    let mut forged = input.clone();
    forged["stickerPack"]["items"][0]["data"] = json!("eWVz");
    assert_eq!(StickerPack::parse(&forged).err(), Some(INVALID_INPUT));
    let mut path = input;
    path["stickerPack"]["items"][0]["path"] = json!("file.webm");
    assert_eq!(StickerPack::parse(&path).err(), Some(INVALID_INPUT));
  }

  #[test]
  fn hydrates_verified_data_larger_than_a_helper_frame_and_strips_key() {
    let root = tempfile::tempdir().unwrap();
    let job = root.path().join("sticker-uploads").join(KEY);
    fs::create_dir_all(&job).unwrap();
    let bytes = vec![1; MAX_STICKER_BYTES as usize];
    fs::write(job.join("0.webm"), &bytes).unwrap();
    let mut input = add(&bytes);
    assert!(serde_json::to_vec(&input).unwrap().len() < 65536);
    StickerPack::parse(&input)
      .unwrap()
      .hydrate(root.path(), &mut input)
      .unwrap();
    assert!(serde_json::to_vec(&input).unwrap().len() > 262144);
    assert!(input["stickerPack"].get("uploadKey").is_none());
    let data = input["stickerPack"]["items"][0]["data"].as_str().unwrap();
    assert_eq!(STANDARD.decode(data).unwrap(), bytes);
  }

  #[test]
  fn rejects_bad_files_without_hydrating_any_descriptor() {
    let root = tempfile::tempdir().unwrap();
    let job = root.path().join("sticker-uploads").join(KEY);
    let bytes = b"bytes";
    let mut input = add(bytes);
    assert_eq!(
      StickerPack::parse(&input)
        .unwrap()
        .hydrate(root.path(), &mut input),
      Err(INVALID_UPLOAD)
    );
    fs::create_dir_all(&job).unwrap();
    let first = job.join("0.webm");
    let second = job.join("1.webm");
    fs::write(&first, bytes).unwrap();
    let item = input["stickerPack"]["items"][0].clone();
    input["stickerPack"]["items"]
      .as_array_mut()
      .unwrap()
      .push(item);
    let original = input.clone();
    for wrong_bytes in [b"wrong".as_slice(), b"same bytes plus a suffix"] {
      fs::write(&second, wrong_bytes).unwrap();
      assert_eq!(
        StickerPack::parse(&input)
          .unwrap()
          .hydrate(root.path(), &mut input),
        Err(INVALID_UPLOAD)
      );
      assert_eq!(input, original);
    }
    fs::remove_file(&second).unwrap();
    let outside = root.path().join("outside.webm");
    fs::write(&outside, bytes).unwrap();
    fs::hard_link(&outside, &second).unwrap();
    assert_eq!(
      StickerPack::parse(&input)
        .unwrap()
        .hydrate(root.path(), &mut input),
      Err(INVALID_UPLOAD)
    );
    assert_eq!(input, original);
  }

  #[cfg(windows)]
  #[test]
  fn rejects_a_junction_to_an_upload_directory_outside_the_spool() {
    use std::process::Command;

    let root = tempfile::tempdir().unwrap();
    let uploads = root.path().join("sticker-uploads");
    let outside = root.path().join("outside");
    fs::create_dir(&uploads).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("0.webm"), b"bytes").unwrap();
    let output = Command::new("powershell.exe")
      .args(["-NoProfile", "-NonInteractive", "-Command",
        "New-Item -ItemType Junction -Path $env:BERESTA_LINK_TEST -Target $env:BERESTA_TARGET_TEST -ErrorAction Stop | Out-Null"])
      .env("BERESTA_LINK_TEST", uploads.join(KEY))
      .env("BERESTA_TARGET_TEST", outside)
      .output().unwrap();
    assert!(output.status.success(), "{:?}", output.status);
    let mut input = add(b"bytes");
    assert_eq!(
      StickerPack::parse(&input)
        .unwrap()
        .hydrate(root.path(), &mut input),
      Err(INVALID_UPLOAD)
    );
  }

  #[test]
  fn enforces_64kib_emoji_limit_while_allowing_larger_stickers() {
    let emoji_over = vec![1; (MAX_EMOJI_BYTES + 1) as usize];
    let emoji_payload = json!({
      "stickerPack": {
        "action": "add", "shortName": "Example_emoji", "kind": "emoji", "uploadKey": KEY,
        "items": [{ "bytes": emoji_over.len(), "w": 100, "h": 100, "duration": 2.0,
          "sha256": format!("{:x}", Sha256::digest(&emoji_over)), "emoji": "😀" }]
      }
    });
    assert_eq!(StickerPack::parse(&emoji_payload).err(), Some(INVALID_INPUT));

    let sticker_ok = vec![1; 100_000];
    let sticker_payload = add(&sticker_ok);
    assert!(StickerPack::parse(&sticker_payload).is_ok());
  }
}
