use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use tauri::{AppHandle, Manager, WebviewBuilder};
use url::Url;

pub(crate) const FILE_SAVE_TIMEOUT: Duration = Duration::from_secs(90 * 60);

pub(crate) fn is_smoke_test() -> bool {
  std::env::var("EGOIST_RELAY_SMOKE_TEST").as_deref() == Ok("1")
}

pub(crate) fn sanitize_media_worker_environment(command: &mut Command) {
  for (name, _) in std::env::vars_os() {
    let key = name.to_string_lossy().to_ascii_lowercase();
    if key.contains("proxy")
      || matches!(
        key.as_str(),
        "node_options" | "node_extra_ca_certs" | "node_tls_reject_unauthorized" | "sslkeylogfile"
      )
    {
      command.env_remove(name);
    }
  }
}

pub(crate) fn smoke_download_directory() -> Option<PathBuf> {
  if !is_smoke_test() {
    return None;
  }
  let profile = PathBuf::from(std::env::var_os("EGOIST_RELAY_TEST_PROFILE")?);
  if !profile.is_absolute() || !profile.is_dir() {
    return None;
  }
  let directory = profile.join("downloads");
  let profile_metadata = fs::symlink_metadata(&profile).ok()?;
  let directory_metadata = fs::symlink_metadata(&directory).ok()?;
  if profile_metadata.file_type().is_symlink()
    || directory_metadata.file_type().is_symlink()
    || !directory_metadata.is_dir()
  {
    return None;
  }
  let canonical_profile = fs::canonicalize(&profile).ok()?;
  let canonical_directory = fs::canonicalize(&directory).ok()?;
  if canonical_directory != canonical_profile.join("downloads") {
    return None;
  }
  Some(canonical_directory)
}

pub(crate) fn get_service_data_directory(
  app_handle: &AppHandle,
  service: &str,
) -> Result<PathBuf, String> {
  let root = if is_smoke_test() {
    let profile = std::env::var_os("EGOIST_RELAY_TEST_PROFILE")
      .map(PathBuf::from)
      .ok_or_else(|| "Smoke tests require an isolated EGOIST_RELAY_TEST_PROFILE".to_string())?;
    if !profile.is_absolute() || !profile.is_dir() {
      return Err("The smoke-test profile must be an existing absolute directory".to_string());
    }
    profile
  } else {
    app_handle
      .path()
      .app_local_data_dir()
      .map_err(|error| format!("Failed to locate the service profile: {error}"))?
  };
  Ok(root.join(service))
}

/// Аргументы WebView2 для окружения сервиса: значения по умолчанию Wry 0.57.0 (явные аргументы их заменяют),
/// а также автозапуск медиа для X и Instagram.
#[cfg(windows)]
pub(crate) fn service_browser_arguments(service: &str) -> String {
  let mut arguments = String::from(
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
     --enable-quic --enable-gpu-rasterization --enable-zero-copy",
  );
  if matches!(service, "x" | "instagram") {
    arguments.push_str(" --autoplay-policy=no-user-gesture-required --disk-cache-size=536870912");
  }
  arguments
}

pub(crate) fn apply_service_network_profile<R: tauri::Runtime>(
  builder: WebviewBuilder<R>,
  service: &str,
) -> WebviewBuilder<R> {
  #[cfg(windows)]
  let builder = builder.additional_browser_args(&service_browser_arguments(service));
  #[cfg(not(windows))]
  let _ = service;
  builder
}

pub(crate) fn canonicalize_media_url(value: &str) -> Result<String, String> {
  if value.len() > 4096
    || value.chars().any(|ch| ch <= ' ' || ch == '\\' || ch == '%')
    || value.split('/').any(|part| {
      part == "."
        || part == ".."
        || part.starts_with(".?")
        || part.starts_with("..?")
        || part.starts_with(".#")
        || part.starts_with("..#")
    })
  {
    return Err("MEDIA_URL_DENIED".into());
  }
  let url = Url::parse(value).map_err(|_| "MEDIA_URL_DENIED")?;
  if url.scheme() != "https"
    || !url.username().is_empty()
    || url.password().is_some()
    || url.port_or_known_default() != Some(443)
  {
    return Err("MEDIA_URL_DENIED".into());
  }
  let host = url.host_str().ok_or("MEDIA_URL_DENIED")?;
  let raw_path = url.path().strip_suffix('/').unwrap_or(url.path());
  let segments: Vec<_> = raw_path
    .strip_prefix('/')
    .ok_or("MEDIA_URL_DENIED")?
    .split('/')
    .collect();
  if segments.iter().any(|part| part.is_empty()) {
    return Err("MEDIA_URL_DENIED".into());
  }
  if matches!(
    host,
    "youtube.com" | "www.youtube.com" | "m.youtube.com" | "youtu.be"
  ) {
    let video: String = if host == "youtu.be" && segments.len() == 1 {
      segments[0].into()
    } else if url.path() == "/watch" {
      let values: Vec<_> = url
        .query_pairs()
        .filter(|(key, _)| key == "v")
        .map(|(_, value)| value.to_string())
        .collect();
      if values.len() != 1 {
        return Err("MEDIA_URL_DENIED".into());
      }
      values[0].clone()
    } else if segments.len() == 2 && matches!(segments[0], "shorts" | "embed") {
      segments[1].into()
    } else {
      return Err("MEDIA_URL_DENIED".into());
    };
    if video.len() != 11
      || !video
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
      return Err("MEDIA_URL_DENIED".into());
    }
    return Ok(format!("https://www.youtube.com/watch?v={video}"));
  }
  if matches!(host, "instagram.com" | "www.instagram.com") {
    const RESERVED_PROFILE: &[&str] = &[
      "home", "search", "explore", "reel", "reels", "accounts", "direct", "messages", "i",
      "settings", "login", "p", "tv",
    ];
    let authority = value
      .get(8..)
      .and_then(|rest| rest.split(['/', '?', '#']).next());
    if !value
      .get(..8)
      .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
      || !authority.is_some_and(|source| {
        source.eq_ignore_ascii_case(host)
          || source
            .strip_suffix(":443")
            .is_some_and(|source| source.eq_ignore_ascii_case(host))
      })
    {
      return Err("MEDIA_URL_DENIED".into());
    }
    let (kind, id) = match segments.as_slice() {
      [kind, id] if matches!(*kind, "p" | "reel" | "reels" | "tv") => (*kind, *id),
      [profile, kind, id]
        if matches!(*kind, "p" | "reel" | "reels")
          && profile.len() <= 30
          && profile
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.')
          && !RESERVED_PROFILE
            .iter()
            .any(|name| profile.eq_ignore_ascii_case(name)) =>
      {
        (*kind, *id)
      }
      _ => return Err("MEDIA_URL_DENIED".into()),
    };
    if !(5..=64).contains(&id.len())
      || !id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
      return Err("MEDIA_URL_DENIED".into());
    }
    return Ok(format!(
      "https://www.instagram.com/{}/{id}/",
      if kind == "reels" { "reel" } else { kind }
    ));
  }
  if matches!(
    host,
    "x.com" | "www.x.com" | "twitter.com" | "www.twitter.com" | "mobile.twitter.com"
  ) && segments.len() == 3
    && segments[1] == "status"
    && (1..=30).contains(&segments[0].len())
    && segments[0]
      .chars()
      .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    && (5..=24).contains(&segments[2].len())
    && segments[2].chars().all(|ch| ch.is_ascii_digit())
  {
    return Ok(format!("https://x.com/i/status/{}", segments[2]));
  }
  Err("MEDIA_URL_DENIED".into())
}

pub(crate) struct OwnedDirectory {
  root: PathBuf,
  path: PathBuf,
  lock: Option<File>,
}

impl OwnedDirectory {
  pub(crate) fn create_in(root: PathBuf) -> Result<Self, String> {
    if root.exists() && root.is_symlink() {
      return Err("MEDIA_PATH_DENIED".into());
    }
    fs::create_dir_all(&root).map_err(|_| "MEDIA_PATH_DENIED")?;
    let root = fs::canonicalize(root).map_err(|_| "MEDIA_PATH_DENIED")?;
    cleanup_stale(&root);
    let path = root.join(format!("job-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&path).map_err(|_| "MEDIA_PATH_DENIED")?;
    let lock = match open_lock(&path.join("owner.lock"), true) {
      Ok(lock) => lock,
      Err(_) => {
        let _ = remove_owned_directory(&root, &path);
        return Err("MEDIA_PATH_DENIED".into());
      }
    };
    Ok(Self {
      root,
      path,
      lock: Some(lock),
    })
  }

  pub(crate) fn worker_directory(&self) -> &Path {
    &self.path
  }

  pub(crate) fn join(&self, name: &str) -> PathBuf {
    self.path.join(name)
  }

  pub(crate) fn prepare_worker(&self, name: &str, source: &str) -> Result<PathBuf, String> {
    if !matches!(name, "inline-media-resolver.mjs" | "social-media-fetch.mjs") {
      return Err("MEDIA_PATH_DENIED".into());
    }
    let files = [
      ("media-proxy.mjs", include_str!("../../scripts/media-proxy.mjs")),
      (name, source),
    ];
    for (file_name, contents) in files {
      let path = self.path.join(file_name);
      match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut file) => file
          .write_all(contents.as_bytes())
          .map_err(|_| "MEDIA_PATH_DENIED")?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
          let metadata = fs::symlink_metadata(&path).map_err(|_| "MEDIA_PATH_DENIED")?;
          if !metadata.is_file()
            || metadata.file_type().is_symlink()
            || fs::read(&path).map_err(|_| "MEDIA_PATH_DENIED")? != contents.as_bytes()
          {
            return Err("MEDIA_PATH_DENIED".into());
          }
        }
        Err(_) => return Err("MEDIA_PATH_DENIED".into()),
      }
    }
    Ok(self.path.join(name))
  }

  pub(crate) fn cleanup(mut self) -> Result<(), String> {
    self.lock.take();
    remove_owned_directory(&self.root, &self.path)
  }
}

impl Drop for OwnedDirectory {
  fn drop(&mut self) {
    self.lock.take();
    let _ = remove_owned_directory(&self.root, &self.path);
  }
}

pub(crate) fn create_destination_staging(downloads: &Path) -> Result<OwnedDirectory, String> {
  if downloads.is_symlink() || !downloads.is_dir() {
    return Err("MEDIA_PATH_DENIED".into());
  }
  let downloads = fs::canonicalize(downloads).map_err(|_| "MEDIA_PATH_DENIED")?;
  OwnedDirectory::create_in(downloads.join(".egoist-relay-media"))
}

fn open_lock(path: &Path, create: bool) -> std::io::Result<File> {
  let mut options = OpenOptions::new();
  options.read(true).write(true).create_new(create);
  #[cfg(windows)]
  {
    use std::os::windows::fs::OpenOptionsExt;
    options.share_mode(0);
  }
  options.open(path)
}

fn remove_owned_directory(root: &Path, path: &Path) -> Result<(), String> {
  if path.parent() != Some(root) {
    return Err("MEDIA_PATH_DENIED".into());
  }
  let name = path
    .file_name()
    .and_then(|name| name.to_str())
    .ok_or("MEDIA_PATH_DENIED")?;
  if !name.starts_with("job-")
    || uuid::Uuid::parse_str(&name[4..]).is_err()
    || path.is_symlink()
  {
    return Err("MEDIA_PATH_DENIED".into());
  }
  for _ in 0..10 {
    match fs::remove_dir_all(path) {
      Ok(()) => return Ok(()),
      Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
      Err(_) => std::thread::sleep(Duration::from_millis(50)),
    }
  }
  Err("MEDIA_CLEANUP_FAILED".into())
}

pub(crate) fn cleanup_stale(root: &Path) {
  let Ok(entries) = fs::read_dir(root) else {
    return;
  };
  for entry in entries.take(64).flatten() {
    let path = entry.path();
    let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
      continue;
    };
    if !name.starts_with("job-")
      || uuid::Uuid::parse_str(&name[4..]).is_err()
      || path.is_symlink()
      || !path.is_dir()
    {
      continue;
    }
    let marker = path.join("owner.lock");
    if marker.is_symlink() {
      continue;
    }
    if let Ok(lock) = open_lock(&marker, false) {
      drop(lock);
      let _ = remove_owned_directory(root, &path);
    }
  }
}

#[cfg(windows)]
pub(crate) fn publish_no_replace(partial: &Path, destination: &Path) -> std::io::Result<()> {
  use std::os::windows::ffi::OsStrExt;
  #[link(name = "Kernel32")]
  unsafe extern "system" {
    fn MoveFileW(existing: *const u16, new: *const u16) -> i32;
  }
  let partial: Vec<_> = partial.as_os_str().encode_wide().chain(Some(0)).collect();
  let destination: Vec<_> = destination
    .as_os_str()
    .encode_wide()
    .chain(Some(0))
    .collect();
  // Both paths share the Downloads volume; `MoveFileW` never replaces a destination
  if unsafe { MoveFileW(partial.as_ptr(), destination.as_ptr()) } == 0 {
    return Err(std::io::Error::last_os_error());
  }
  Ok(())
}

#[cfg(not(windows))]
pub(crate) fn publish_no_replace(partial: &Path, destination: &Path) -> std::io::Result<()> {
  fs::hard_link(partial, destination)?;
  let _ = fs::remove_file(partial);
  Ok(())
}

#[cfg(windows)]
pub(crate) fn ensure_private_directory(directory: &Path) -> Result<(), String> {
  if !directory.is_absolute() {
    return Err("MEDIA_JOURNAL_UNAVAILABLE".into());
  }
  if let Some(parent) = directory.parent() {
    fs::create_dir_all(parent).map_err(|_| "MEDIA_JOURNAL_UNAVAILABLE")?;
  }
  crate::platform::win_acl::secure_directory(directory).map_err(|error| {
    match error {
      crate::platform::win_acl::AclError::InputDenied => "MEDIA_INPUT_DENIED",
      crate::platform::win_acl::AclError::Unavailable => "MEDIA_JOURNAL_UNAVAILABLE",
      crate::platform::win_acl::AclError::AclFailed => "MEDIA_JOURNAL_ACL_FAILED",
    }
    .into()
  })
}

#[cfg(not(windows))]
pub(crate) fn ensure_private_directory(_directory: &Path) -> Result<(), String> {
  Err("MEDIA_JOURNAL_WINDOWS_REQUIRED".into())
}

#[cfg(windows)]
pub(crate) fn replace_atomically(source: &Path, destination: &Path) -> Result<(), String> {
  use std::os::windows::ffi::OsStrExt;
  #[link(name = "Kernel32")]
  unsafe extern "system" {
    fn MoveFileExW(source: *const u16, destination: *const u16, flags: u32) -> i32;
  }
  let wide = |path: &Path| -> Result<Vec<u16>, String> {
    let mut value: Vec<_> = path.as_os_str().encode_wide().collect();
    if value.contains(&0) {
      return Err("MEDIA_INPUT_DENIED".into());
    }
    value.push(0);
    Ok(value)
  };
  let source = wide(source)?;
  let destination = wide(destination)?;
  // Оба пути лежат в одном защищённом каталоге и на одном томе
  if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), 0x1 | 0x8) } == 0 {
    return Err("MEDIA_JOURNAL_WRITE_FAILED".into());
  }
  Ok(())
}

#[cfg(not(windows))]
pub(crate) fn replace_atomically(source: &Path, destination: &Path) -> Result<(), String> {
  fs::rename(source, destination).map_err(|_| "MEDIA_JOURNAL_WRITE_FAILED".into())
}

#[cfg(windows)]
pub(crate) fn free_space(path: &Path) -> Option<u64> {
  use std::os::windows::ffi::OsStrExt;
  #[link(name = "kernel32")]
  unsafe extern "system" {
    fn GetDiskFreeSpaceExW(
      directory: *const u16,
      available: *mut u64,
      total: *mut u64,
      free: *mut u64,
    ) -> i32;
  }
  let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
  let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
  // SAFETY: буфер завершается нулём, все три указателя валидны на время вызова.
  let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
  (ok != 0).then_some(available)
}

#[cfg(not(windows))]
pub(crate) fn free_space(_path: &Path) -> Option<u64> {
  None
}
