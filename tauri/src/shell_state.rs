use std::sync::{
  LazyLock, Mutex, OnceLock,
  atomic::{AtomicBool, Ordering},
};
use tauri::{AppHandle, Webview};

pub(crate) fn require_main(webview: &Webview) -> Result<(), String> {
  let url = webview.url().map_err(|_| "SHARE_SOURCE_DENIED")?;
  let local = (matches!(url.scheme(), "http" | "https")
    && matches!(
      url.host_str(),
      Some("tauri.localhost" | "localhost" | "127.0.0.1")
    ))
    || (url.scheme() == "tauri" && url.host_str() == Some("localhost"));
  if webview.label() != "main" || !local {
    return Err("SHARE_SOURCE_DENIED".into());
  }
  Ok(())
}

const DEFAULT_APP: &str = "telegram";

static ACTIVE_APP: LazyLock<Mutex<String>> = LazyLock::new(|| Mutex::new(DEFAULT_APP.to_string()));
static SOCIAL_OVERLAY: AtomicBool = AtomicBool::new(false);

static WORKSPACE_COVER_HOOK: OnceLock<fn(&AppHandle) -> bool> = OnceLock::new();
static SERVICE_READY_HOOK: OnceLock<fn(&str)> = OnceLock::new();
static SOCIAL_OVERLAY_HOOK: OnceLock<fn(&AppHandle, bool) -> Result<(), String>> = OnceLock::new();

pub(crate) fn get_active_app() -> String {
  ACTIVE_APP
    .lock()
    .unwrap_or_else(|poisoned| poisoned.into_inner())
    .clone()
}

pub(crate) fn set_active_app(app: &str) {
  *ACTIVE_APP
    .lock()
    .unwrap_or_else(|poisoned| poisoned.into_inner()) = app.to_string();
}

pub(crate) fn has_social_overlay() -> bool {
  SOCIAL_OVERLAY.load(Ordering::Acquire)
}

pub(crate) fn set_social_overlay_flag(visible: bool) {
  SOCIAL_OVERLAY.store(visible, Ordering::Release);
}

pub(crate) fn register_social_overlay_hook(handler: fn(&AppHandle, bool) -> Result<(), String>) {
  let _ = SOCIAL_OVERLAY_HOOK.set(handler);
}

pub(crate) fn set_social_overlay(app: &AppHandle, visible: bool) -> Result<(), String> {
  if let Some(handler) = SOCIAL_OVERLAY_HOOK.get() {
    handler(app, visible)
  } else {
    set_social_overlay_flag(visible);
    Ok(())
  }
}

pub(crate) fn register_workspace_cover_hook(handler: fn(&AppHandle) -> bool) {
  let _ = WORKSPACE_COVER_HOOK.set(handler);
}

pub(crate) fn cover_workspace_views(app: &AppHandle) -> bool {
  WORKSPACE_COVER_HOOK.get().is_some_and(|handler| handler(app))
}

pub(crate) fn register_service_ready_hook(handler: fn(&str)) {
  let _ = SERVICE_READY_HOOK.set(handler);
}

pub(crate) fn notify_service_ready(service: &str) {
  if let Some(handler) = SERVICE_READY_HOOK.get() {
    handler(service);
  }
}
