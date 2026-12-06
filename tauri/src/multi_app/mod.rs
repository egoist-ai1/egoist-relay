use std::sync::{
  Condvar, LazyLock, Mutex, Once, OnceLock,
  atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use tauri::{
  AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Position, Rect, Size,
  WebviewBuilder, WebviewUrl, WebviewWindowBuilder,
  webview::{DownloadEvent, NewWindowFeatures, NewWindowResponse},
};
#[cfg(not(windows))]
use tauri::webview::PageLoadEvent;
use url::Url;

mod downloads;
#[cfg(windows)]
mod media_context;
mod recovery;
use recovery::WebviewOpError;
mod sleep;
pub mod instagram_view;
pub mod relay_cache;
mod service_url;
pub use service_url::AppBounds;
use service_url::*;
use crate::fs_guard::{
  apply_service_network_profile, get_service_data_directory, is_smoke_test,
  service_browser_arguments,
};
use crate::shell_state::{
  cover_workspace_views, get_active_app, has_social_overlay, notify_service_ready,
  set_active_app, set_social_overlay_flag,
};

const SERVICE_LOAD_TIMEOUT: Duration = Duration::from_secs(45);
const X_LOAD_TIMEOUT: Duration = Duration::from_secs(18);
const X_INTERACTIVE_LOAD_TIMEOUT: Duration = Duration::from_secs(35);

struct ServiceLoadDeadline {
  generation: u64,
  expires_at: Option<Instant>,
  waiting_for_x_controls: bool,
  notification_retry: recovery::NotificationRetry,
}

impl ServiceLoadDeadline {
  #[cfg(windows)]
  fn observe_x_document(&mut self) -> bool {
    let Some(expires_at) = self.expires_at else {
      return false;
    };
    if self.waiting_for_x_controls {
      return false;
    }
    self.waiting_for_x_controls = true;
    self.expires_at = Some(expires_at.max(Instant::now() + std::time::Duration::from_secs(35)));
    true
  }
}

struct ServiceLoadWatchdog {
  state: Mutex<ServiceLoadDeadline>,
  changed: Condvar,
  worker: Once,
}

enum WatchAction {
  Retry(u64, u64),
  Timeout(u64, bool),
}

impl ServiceLoadWatchdog {
  const fn new() -> Self {
    Self {
      state: Mutex::new(ServiceLoadDeadline {
        generation: 0,
        expires_at: None,
        waiting_for_x_controls: false,
        notification_retry: recovery::NotificationRetry::new(),
      }),
      changed: Condvar::new(),
      worker: Once::new(),
    }
  }

  fn arm_retry(&self, now: Instant) {
    let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
    if state.notification_retry.arm(now) {
      self.changed.notify_one();
    }
  }

  fn cancel_retry(&self) {
    let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
    state.notification_retry.cancel();
    self.changed.notify_one();
  }

  fn reset_retry(&self) {
    let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
    state.notification_retry.reset();
    self.changed.notify_one();
  }

  fn begin_load(&self, deadline: Instant, spawn_worker: impl FnOnce()) {
    self.worker.call_once(spawn_worker);
    {
      let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
      state.generation = state.generation.wrapping_add(1);
      state.expires_at = Some(deadline);
      state.waiting_for_x_controls = false;
      state.notification_retry.cancel();
    }
    self.changed.notify_one();
  }

  fn cancel_deadline(&self) -> u64 {
    let generation = {
      let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
      state.generation = state.generation.wrapping_add(1);
      state.expires_at = None;
      state.notification_retry.cancel();
      state.generation
    };
    self.changed.notify_one();
    generation
  }

  fn load_generation(&self) -> u64 {
    self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).generation
  }

  #[cfg(windows)]
  fn observe_x_document(&self) {
    let extended = self
      .state
      .lock()
      .unwrap_or_else(|error| error.into_inner())
      .observe_x_document();
    if extended {
      self.changed.notify_one();
    }
  }

  fn finish_retry(&self, generation: u64, ticket: u64, allowed: bool) -> bool {
    let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
    let is_current = state.generation == generation;
    state.notification_retry.finish_queue(ticket, allowed && is_current)
  }

  fn wait_next(&self) -> WatchAction {
    loop {
      let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
      let retry_at = state.notification_retry.deadline();
      let Some(expires_at) = retry_at.or(state.expires_at) else {
        drop(self.changed.wait(state).unwrap_or_else(|poisoned| poisoned.into_inner()));
        continue;
      };
      let remaining = expires_at.saturating_duration_since(Instant::now());
      if !remaining.is_zero() {
        drop(self.changed.wait_timeout(state, remaining).unwrap_or_else(|poisoned| poisoned.into_inner()));
        continue;
      }
      let generation = state.generation;
      if retry_at.is_some()
        && let Some(ticket) = state.notification_retry.queue()
      {
        return WatchAction::Retry(generation, ticket);
      }
      let waiting_for_x_controls = state.waiting_for_x_controls;
      state.expires_at = None;
      return WatchAction::Timeout(generation, waiting_for_x_controls);
    }
  }

  fn is_timeout_current(&self, generation: u64) -> bool {
    let state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    state.generation == generation && state.expires_at.is_none()
  }
}

static CURRENT_X_BOUNDS: LazyLock<Mutex<Option<AppBounds>>> = LazyLock::new(|| Mutex::new(None));
static X_LOAD_STATE: LazyLock<Mutex<&'static str>> = LazyLock::new(|| Mutex::new("loading"));
static X_WAITING_TO_SHOW: AtomicBool = AtomicBool::new(false);
static X_AUTH_WINDOW_SEQUENCE: AtomicU64 = AtomicU64::new(1);
static INSTAGRAM_LOAD_STATE: LazyLock<Mutex<&'static str>> =
  LazyLock::new(|| Mutex::new("loading"));
static INSTAGRAM_WAITING_TO_SHOW: AtomicBool = AtomicBool::new(false);
static X_LOAD_WATCHDOG: ServiceLoadWatchdog = ServiceLoadWatchdog::new();
static INSTAGRAM_LOAD_WATCHDOG: ServiceLoadWatchdog = ServiceLoadWatchdog::new();
static WEBVIEW_CREATION_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
const SMOKE_CANCEL_DOWNLOAD_URL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVR4nGNgAAIAAAUAAXpeqz8AAAAASUVORK5CYII=";
static SOCIAL_MAIN_HIDDEN: AtomicBool = AtomicBool::new(false);

static MAIN_THREAD: OnceLock<std::thread::ThreadId> = OnceLock::new();
static X_RECREATE_LIMITER: Mutex<recovery::RecreateLimiter> = Mutex::new(recovery::RecreateLimiter::new());
static INSTAGRAM_RECREATE_LIMITER: Mutex<recovery::RecreateLimiter> = Mutex::new(recovery::RecreateLimiter::new());
static X_RECOVERING: AtomicBool = AtomicBool::new(false);
static INSTAGRAM_RECOVERING: AtomicBool = AtomicBool::new(false);
static X_AUTO_RETRY: recovery::AutoRetry = recovery::AutoRetry::new();
static INSTAGRAM_AUTO_RETRY: recovery::AutoRetry = recovery::AutoRetry::new();
static X_LOAD_TIMER: recovery::LoadTimer = recovery::LoadTimer::new();
static INSTAGRAM_LOAD_TIMER: recovery::LoadTimer = recovery::LoadTimer::new();
const MAIN_THREAD_TIMEOUT: Duration = Duration::from_secs(3);

/// Р В РІР‚вЂќР В Р’В°Р В РЎвЂ”Р В РЎвЂўР В РЎВР В РЎвЂР В Р вЂ¦Р В Р’В°Р В Р’ВµР РЋРІР‚С™ Р В РЎвЂ“Р В Р’В»Р В Р’В°Р В Р вЂ Р В Р вЂ¦Р РЋРІР‚в„–Р В РІвЂћвЂ“ Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР В РЎвЂќ; Р В Р вЂ Р РЋРІР‚в„–Р В Р’В·Р РЋРІР‚в„–Р В Р вЂ Р В Р’В°Р В Р’ВµР РЋРІР‚С™Р РЋР С“Р РЋР РЏ Р В РЎвЂР В Р’В· `setup`, Р В РЎвЂќР В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР РЋР вЂљР РЋРІР‚в„–Р В РІвЂћвЂ“ Р В РЎвЂР В РўвЂР РЋРІР‚ВР РЋРІР‚С™ Р В Р вЂ¦Р В Р’В° Р В Р вЂ¦Р РЋРІР‚ВР В РЎВ.
pub fn note_main_thread() {
  let _ = MAIN_THREAD.set(std::thread::current().id());
}

fn is_main_thread() -> bool {
  MAIN_THREAD.get() == Some(&std::thread::current().id())
}

/// Р В РІР‚в„ўР РЋРІР‚в„–Р В РЎвЂ”Р В РЎвЂўР В Р’В»Р В Р вЂ¦Р РЋР РЏР В Р’ВµР РЋРІР‚С™ `f` Р В Р вЂ¦Р В Р’В° Р В РЎвЂ“Р В Р’В»Р В Р’В°Р В Р вЂ Р В Р вЂ¦Р В РЎвЂўР В РЎВ Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР В РЎвЂќР В Р’Вµ Р В РЎвЂ Р В Р вЂ Р В РЎвЂўР В Р’В·Р В Р вЂ Р РЋР вЂљР В Р’В°Р РЋРІР‚В°Р В Р’В°Р В Р’ВµР РЋРІР‚С™ Р РЋР вЂљР В Р’ВµР В Р’В·Р РЋРЎвЂњР В Р’В»Р РЋР Р‰Р РЋРІР‚С™Р В Р’В°Р РЋРІР‚С™. Р В РЎСљР В Р’В° Р РЋР С“Р В Р’В°Р В РЎВР В РЎвЂўР В РЎВ Р В РЎвЂ“Р В Р’В»Р В Р’В°Р В Р вЂ Р В Р вЂ¦Р В РЎвЂўР В РЎВ Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР В РЎвЂќР В Р’Вµ `f` Р В Р вЂ Р РЋРІР‚в„–Р В Р’В·Р РЋРІР‚в„–Р В Р вЂ Р В Р’В°Р В Р’ВµР РЋРІР‚С™Р РЋР С“Р РЋР РЏ
/// Р В Р вЂ¦Р В Р’В°Р В РЎвЂ”Р РЋР вЂљР РЋР РЏР В РЎВР РЋРЎвЂњР РЋР вЂ№: Р В Р’В¶Р В РўвЂР В Р’В°Р РЋРІР‚С™Р РЋР Р‰ Р РЋР С“Р В РЎвЂўР В Р’В±Р РЋР С“Р РЋРІР‚С™Р В Р вЂ Р В Р’ВµР В Р вЂ¦Р В Р вЂ¦Р РЋРЎвЂњР РЋР вЂ№ Р В РЎвЂўР РЋРІР‚РЋР В Р’ВµР РЋР вЂљР В Р’ВµР В РўвЂР РЋР Р‰ Р В Р вЂ¦Р В Р’ВµР В Р’В»Р РЋР Р‰Р В Р’В·Р РЋР РЏ (Р В РЎвЂќР В РЎвЂўР В Р’В»Р В Р’В±Р РЋР РЉР В РЎвЂќР В РЎвЂ WebView2, `on_window_event`). Р В Р Р‹ Р В РўвЂР РЋР вЂљР РЋРЎвЂњР В РЎвЂ“Р В РЎвЂўР В РЎвЂ“Р В РЎвЂў
/// Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР В РЎвЂќР В Р’В° Р В РЎвЂўР В Р’В¶Р В РЎвЂР В РўвЂР В Р’В°Р В Р вЂ¦Р В РЎвЂР В Р’Вµ Р В РЎвЂўР В РЎвЂ“Р РЋР вЂљР В Р’В°Р В Р вЂ¦Р В РЎвЂР РЋРІР‚РЋР В Р’ВµР В Р вЂ¦Р В РЎвЂў `MAIN_THREAD_TIMEOUT`; Р В Р вЂ¦Р В Р’Вµ Р В РўвЂР В Р’ВµР РЋР вЂљР В Р’В¶Р В РЎвЂР РЋРІР‚С™Р В Р’Вµ Р РЋРІР‚С™Р В Р’В°Р В РЎВ Р В Р’В±Р В Р’В»Р В РЎвЂўР В РЎвЂќР В РЎвЂР РЋР вЂљР В РЎвЂўР В Р вЂ Р В РЎвЂќР В РЎвЂ, Р В РЎвЂќР В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР РЋР вЂљР РЋРІР‚в„–Р В Р’Вµ Р В Р вЂ¦Р РЋРЎвЂњР В Р’В¶Р В Р вЂ¦Р РЋРІР‚в„– Р В РЎвЂ“Р В Р’В»Р В Р’В°Р В Р вЂ Р В Р вЂ¦Р В РЎвЂўР В РЎВР РЋРЎвЂњ Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР В РЎвЂќР РЋРЎвЂњ.
pub(crate) fn run_on_main<T: Send + 'static>(
  app: &AppHandle,
  f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, WebviewOpError> {
  if is_main_thread() {
    return Ok(f());
  }
  let (sender, receiver) = std::sync::mpsc::channel();
  app
    .run_on_main_thread(move || {
      let _ = sender.send(f());
    })
    .map_err(|error| WebviewOpError::Timeout(format!("Main thread is unavailable: {error}")))?;
  receiver
    .recv_timeout(MAIN_THREAD_TIMEOUT)
    .map_err(|_| WebviewOpError::Timeout("Main thread did not respond in time".to_string()))
}

/// Р В РЎСџР РЋР вЂљР В РЎвЂўР В Р вЂ Р В Р’ВµР РЋР вЂљР В РЎвЂќР В Р’В° Р В Р’В¶Р В РЎвЂР В Р вЂ Р В РЎвЂўР РЋР С“Р РЋРІР‚С™Р В РЎвЂ Р В РЎвЂќР В РЎвЂўР В Р вЂ¦Р РЋРІР‚С™Р РЋР вЂљР В РЎвЂўР В Р’В»Р В Р’В»Р В Р’ВµР РЋР вЂљР В Р’В°: Р В РЎВР РЋРІР‚ВР РЋР вЂљР РЋРІР‚С™Р В Р вЂ Р РЋРІР‚в„–Р В РІвЂћвЂ“ Р В РЎвЂќР В РЎвЂўР В Р вЂ¦Р РЋРІР‚С™Р РЋР вЂљР В РЎвЂўР В Р’В»Р В Р’В»Р В Р’ВµР РЋР вЂљ (0x8007139F) Р В РЎвЂўР РЋРІР‚С™Р В Р вЂ Р В Р’ВµР РЋРІР‚РЋР В Р’В°Р В Р’ВµР РЋРІР‚С™ Р В РЎвЂўР РЋРІвЂљВ¬Р В РЎвЂР В Р’В±Р В РЎвЂќР В РЎвЂўР В РІвЂћвЂ“ Р В Р вЂ¦Р В Р’В° IsVisible.
#[cfg(windows)]
fn probe_webview(webview: &tauri::Webview) -> Result<(), WebviewOpError> {
  let (sender, receiver) = std::sync::mpsc::channel();
  webview
    .with_webview(move |platform| {
      let controller = platform.controller();
      let result = unsafe {
        let mut visible = windows_core::BOOL(0);
        controller.IsVisible(&mut visible).and_then(|_| controller.CoreWebView2()).map(|_| ())
      };
      let _ = sender.send(result.map_err(|error| WebviewOpError::Dead(error.to_string())));
    })
    .map_err(|error| WebviewOpError::Timeout(error.to_string()))?;
  receiver
    .recv_timeout(Duration::from_secs(2))
    .map_err(|_| WebviewOpError::Timeout("WebView probe timed out".to_string()))?
}

#[cfg(not(windows))]
fn probe_webview(_: &tauri::Webview) -> Result<(), WebviewOpError> {
  Ok(())
}

/// show/hide/navigate Р В РЎвЂР В РўвЂР РЋРЎвЂњР РЋРІР‚С™ fire-and-forget Р В РЎвЂ Р В Р вЂ Р РЋР С“Р В Р’ВµР В РЎвЂ“Р В РўвЂР В Р’В° Р В РўвЂР В Р’В°Р РЋР вЂ№Р РЋРІР‚С™ Ok; Р В Р’В·Р В РўвЂР В Р’ВµР РЋР С“Р РЋР Р‰ Р В РЎвЂўР В РЎвЂ”Р В Р’ВµР РЋР вЂљР В Р’В°Р РЋРІР‚В Р В РЎвЂР РЋР РЏ Р В Р вЂ Р РЋРІР‚в„–Р В РЎвЂ”Р В РЎвЂўР В Р’В»Р В Р вЂ¦Р РЋР РЏР В Р’ВµР РЋРІР‚С™Р РЋР С“Р РЋР РЏ Р В Р вЂ¦Р В Р’В° Р В РЎвЂ“Р В Р’В»Р В Р’В°Р В Р вЂ Р В Р вЂ¦Р В РЎвЂўР В РЎВ
/// Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР В РЎвЂќР В Р’Вµ Р В РЎвЂ Р РЋР С“Р РЋР вЂљР В Р’В°Р В Р’В·Р РЋРЎвЂњ Р В РЎвЂ”Р РЋР вЂљР В РЎвЂўР В Р вЂ Р В Р’ВµР РЋР вЂљР РЋР РЏР В Р’ВµР РЋРІР‚С™Р РЋР С“Р РЋР РЏ Р РЋР С“Р В РЎвЂўР РЋР С“Р РЋРІР‚С™Р В РЎвЂўР РЋР РЏР В Р вЂ¦Р В РЎвЂР В Р’ВµР В РЎВ Р В РЎвЂќР В РЎвЂўР В Р вЂ¦Р РЋРІР‚С™Р РЋР вЂљР В РЎвЂўР В Р’В»Р В Р’В»Р В Р’ВµР РЋР вЂљР В Р’В°, Р В РЎвЂ”Р В РЎвЂўР РЋР РЉР РЋРІР‚С™Р В РЎвЂўР В РЎВР РЋРЎвЂњ Р В РЎвЂўР РЋРІвЂљВ¬Р В РЎвЂР В Р’В±Р В РЎвЂќР В Р’В° Р В РЎВР РЋРІР‚ВР РЋР вЂљР РЋРІР‚С™Р В Р вЂ Р В РЎвЂўР В РЎвЂ“Р В РЎвЂў WebView Р В Р вЂ Р В РЎвЂР В РўвЂР В Р вЂ¦Р В Р’В° Р В Р вЂ Р РЋРІР‚в„–Р В Р’В·Р РЋРІР‚в„–Р В Р вЂ Р В Р’В°Р РЋР вЂ№Р РЋРІР‚В°Р В Р’ВµР В РЎВР РЋРЎвЂњ.
/// Р В РЎС›Р В Р’В°Р В РІвЂћвЂ“Р В РЎВР В Р’В°Р РЋРЎвЂњР РЋРІР‚С™ Р В РЎвЂ”Р В РЎвЂўР В Р вЂ Р РЋРІР‚С™Р В РЎвЂўР РЋР вЂљР РЋР РЏР В Р’ВµР РЋРІР‚С™Р РЋР С“Р РЋР РЏ Р В РЎвЂўР В РўвЂР В РЎвЂР В Р вЂ¦ Р РЋР вЂљР В Р’В°Р В Р’В·; Р В РЎвЂ”Р В Р’ВµР РЋР вЂљР В Р’ВµР РЋР С“Р В РЎвЂўР В Р’В·Р В РўвЂР В Р’В°Р В Р вЂ Р В Р’В°Р РЋРІР‚С™Р РЋР Р‰ WebView Р В Р вЂ¦Р РЋРЎвЂњР В Р’В¶Р В Р вЂ¦Р В РЎвЂў Р РЋРІР‚С™Р В РЎвЂўР В Р’В»Р РЋР Р‰Р В РЎвЂќР В РЎвЂў Р В РЎвЂ”Р РЋР вЂљР В РЎвЂ `Dead`.
fn webview_op_checked(
  app: &AppHandle,
  label: &'static str,
  op: impl Fn(&tauri::Webview) -> tauri::Result<()> + Clone + Send + 'static,
) -> Result<(), WebviewOpError> {
  recovery::retry_on_timeout(|| {
    let app_for_main = app.clone();
    let op = op.clone();
    run_on_main(app, move || {
      let webview = app_for_main
        .get_webview(label)
        .ok_or_else(|| WebviewOpError::Dead(format!("{label} webview is not available")))?;
      op(&webview).map_err(|error| WebviewOpError::Dead(error.to_string()))?;
      probe_webview(&webview)
    })?
  })
}

fn show_checked(app: &AppHandle, label: &'static str) -> Result<(), WebviewOpError> {
  let shell = app.clone();
  webview_op_checked(app, label, move |webview| {
    if can_present_social(&shell) {
      webview.show()
    } else {
      webview.hide()
    }
  })
}

fn hide_checked(app: &AppHandle, label: &'static str) -> Result<(), WebviewOpError> {
  let app_for_main = app.clone();
  run_on_main(app, move || {
    let Some(webview) = app_for_main.get_webview(label) else { return Ok(()); };
    park_webview(&webview, false)
  })?
}

#[cfg(windows)]
pub(crate) use recovery::hide_native_window_checked;
use recovery::{park_webview, park_window};

fn service_recreate_limiter(service: &str) -> &'static Mutex<recovery::RecreateLimiter> {
  if service == X_APP { &X_RECREATE_LIMITER } else { &INSTAGRAM_RECREATE_LIMITER }
}

fn service_auto_retry(service: &str) -> &'static recovery::AutoRetry {
  if service == X_APP { &X_AUTO_RETRY } else { &INSTAGRAM_AUTO_RETRY }
}

fn service_load_timer(service: &str) -> &'static recovery::LoadTimer {
  if service == X_APP { &X_LOAD_TIMER } else { &INSTAGRAM_LOAD_TIMER }
}

/// Р В РІР‚вЂќР В Р’В°Р В РЎвЂќР РЋР вЂљР РЋРІР‚в„–Р В Р вЂ Р В Р’В°Р В Р’ВµР РЋРІР‚С™ WebView Р РЋР С“Р В Р’ВµР РЋР вЂљР В Р вЂ Р В РЎвЂР РЋР С“Р В Р’В° Р В РЎвЂ Р РЋР С“Р В РЎвЂўР В Р’В·Р В РўвЂР В Р’В°Р РЋРІР‚ВР РЋРІР‚С™ Р В Р’В·Р В Р’В°Р В Р вЂ¦Р В РЎвЂўР В Р вЂ Р В РЎвЂў. Р В РІР‚в„ўР РЋРІР‚в„–Р В Р’В·Р РЋРІР‚в„–Р В Р вЂ Р В Р’В°Р РЋР вЂ№Р РЋРІР‚В°Р В РЎвЂР В РІвЂћвЂ“ Р В РўвЂР В Р’ВµР РЋР вЂљР В Р’В¶Р В РЎвЂР РЋРІР‚С™ `WEBVIEW_CREATION_LOCK`
/// (Р В Р’В»Р В РЎвЂР В Р’В±Р В РЎвЂў Р В Р вЂ Р РЋРІР‚в„–Р В Р’В·Р РЋРІР‚в„–Р В Р вЂ Р В Р’В°Р В Р’ВµР РЋРІР‚С™ Р В Р вЂ¦Р В Р’Вµ Р В РЎвЂР В Р’В· Р В РЎвЂ“Р В Р’В»Р В Р’В°Р В Р вЂ Р В Р вЂ¦Р В РЎвЂўР В РЎвЂ“Р В РЎвЂў Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР В РЎвЂќР В Р’В° Р РЋРІР‚РЋР В Р’ВµР РЋР вЂљР В Р’ВµР В Р’В· `spawn_recovery`).
/// Р В РІР‚вЂќР В Р’В°Р В РЎвЂќР РЋР вЂљР РЋРІР‚в„–Р В Р вЂ Р В Р’В°Р В Р’ВµР РЋРІР‚С™ WebView Р РЋР С“Р В Р’ВµР РЋР вЂљР В Р вЂ Р В РЎвЂР РЋР С“Р В Р’В° (Р В Р’ВµР В РЎвЂ“Р В РЎвЂў Р В Р вЂ Р РЋРІР‚в„–Р В РЎвЂќР В Р’В»Р РЋР вЂ№Р РЋРІР‚РЋР В РЎвЂР В Р’В»Р В РЎвЂ Р В Р вЂ  Р В Р вЂ¦Р В Р’В°Р РЋР С“Р РЋРІР‚С™Р РЋР вЂљР В РЎвЂўР В РІвЂћвЂ“Р В РЎвЂќР В Р’В°Р РЋРІР‚В¦ Р РЋР С“Р В Р’ВµР РЋРІР‚С™Р В РЎвЂ): Р РЋР С“Р В Р’ВµР РЋРІР‚С™Р В Р’ВµР В Р вЂ Р В Р’В°Р РЋР РЏ Р В Р вЂ¦Р В Р’В°Р В РЎвЂ“Р РЋР вЂљР РЋРЎвЂњР В Р’В·Р В РЎвЂќР В Р’В° Р В РЎвЂ”Р РЋР вЂљР В Р’ВµР В РЎвЂќР РЋР вЂљР В Р’В°Р РЋРІР‚В°Р В Р’В°Р В Р’ВµР РЋРІР‚С™Р РЋР С“Р РЋР РЏ.
pub(crate) fn close_service_webview(app: &AppHandle, service: &str) {
  reset_notification_retry(service);
  let label = get_service_label(service);
  let app_for_main = app.clone();
  let _ = run_on_main(app, move || {
    if let Some(webview) = app_for_main.get_webview(label) && let Err(error) = webview.close() {
      log::warn!("[MultiApp] Failed to close {label}: {error}");
    }
  });
}

fn recreate_service_webview(app: &AppHandle, service: &'static str, reason: &str) -> Result<(), String> {
  let allowed = service_recreate_limiter(service)
    .lock()
    .unwrap_or_else(|poisoned| poisoned.into_inner())
    .allow(Instant::now());
  if !allowed {
    log::warn!("[MultiApp] {service} recreation limit reached ({reason})");
    return Err("The service browser keeps failing".to_string());
  }
  log::warn!("[MultiApp] {service} recreating webview: {reason}");
  let main_window = app
    .get_window("main")
    .ok_or_else(|| "Main window not found".to_string())?;
  let label = get_service_label(service);
  let app_for_main = app.clone();
  run_on_main(app, move || {
    if let Some(webview) = app_for_main.get_webview(label)
      && let Err(error) = webview.close()
    {
      log::warn!("[MultiApp] Failed to close {label}: {error}");
    }
  })?;
  sleep::wake(app, service);
  let bounds = resolve_x_bounds(&main_window, get_x_bounds().unwrap_or_else(|| default_x_bounds(&main_window)))?;
  let start_hidden = get_active_app() != service;
  create_social_webview(app, service, &main_window, bounds, start_hidden)?;
  store_x_bounds(bounds);
  if start_hidden {
    sleep::schedule(app, service);
  }
  Ok(())
}

/// Р В РІР‚в„ўР В РЎвЂўР РЋР С“Р РЋР С“Р РЋРІР‚С™Р В Р’В°Р В Р вЂ¦Р В РЎвЂўР В Р вЂ Р В Р’В»Р В Р’ВµР В Р вЂ¦Р В РЎвЂР В Р’Вµ Р В РЎвЂР В Р’В· Р В РЎвЂќР В РЎвЂўР В Р’В»Р В Р’В±Р РЋР РЉР В РЎвЂќР В Р’В° WebView2 (Р В РЎвЂ“Р В Р’В»Р В Р’В°Р В Р вЂ Р В Р вЂ¦Р РЋРІР‚в„–Р В РІвЂћвЂ“ Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР В РЎвЂќ): Р В Р’В±Р В Р’В»Р В РЎвЂўР В РЎвЂќР В РЎвЂР РЋР вЂљР В РЎвЂўР В Р вЂ Р В РЎвЂќР РЋРЎвЂњ Р РЋР С“Р В РЎвЂўР В Р’В·Р В РўвЂР В Р’В°Р В Р вЂ¦Р В РЎвЂР РЋР РЏ Р В Р’В±Р В Р’ВµР РЋР вЂљР РЋРІР‚ВР В РЎВ Р В Р вЂ  Р В РЎвЂўР РЋРІР‚С™Р В РўвЂР В Р’ВµР В Р’В»Р РЋР Р‰Р В Р вЂ¦Р В РЎвЂўР В РЎВ Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР В РЎвЂќР В Р’Вµ,
/// Р В РЎвЂР В Р вЂ¦Р В Р’В°Р РЋРІР‚РЋР В Р’Вµ Р В РЎвЂ“Р В Р’В»Р В Р’В°Р В Р вЂ Р В Р вЂ¦Р РЋРІР‚в„–Р В РІвЂћвЂ“ Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР В РЎвЂќ Р В Р вЂ Р РЋР С“Р РЋРІР‚С™Р В Р’В°Р В Р’В» Р В Р’В±Р РЋРІР‚в„– Р В Р вЂ  Р В РЎвЂўР РЋРІР‚РЋР В Р’ВµР РЋР вЂљР В Р’ВµР В РўвЂР РЋР Р‰ Р В Р’В·Р В Р’В° Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР В РЎвЂќР В РЎвЂўР В РЎВ, Р В РЎвЂќР В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР РЋР вЂљР РЋРІР‚в„–Р В РІвЂћвЂ“ Р В Р’В¶Р В РўвЂР РЋРІР‚ВР РЋРІР‚С™ Р В РЎвЂ“Р В Р’В»Р В Р’В°Р В Р вЂ Р В Р вЂ¦Р РЋРІР‚в„–Р В РІвЂћвЂ“.
fn spawn_recovery(app: &AppHandle, service: &'static str, reason: String) {
  let recovering = if service == X_APP { &X_RECOVERING } else { &INSTAGRAM_RECOVERING };
  if recovering.swap(true, Ordering::AcqRel) {
    return;
  }
  let app = app.clone();
  std::thread::spawn(move || {
    let result = {
      let _guard = WEBVIEW_CREATION_LOCK.lock().unwrap_or_else(|p| p.into_inner());
      recreate_service_webview(&app, service, &reason)
    };
    recovering.store(false, Ordering::Release);
    if let Err(error) = result {
      emit_service_error(&app, service, format!("Failed to recover the service: {error}"));
    }
  });
}

pub(crate) fn set_social_overlay(app: &AppHandle, visible: bool) -> Result<(), String> {
  if visible {
    set_social_overlay_flag(true);
    for label in [X_WEBVIEW_LABEL, INSTAGRAM_WEBVIEW_LABEL] {
      if let Some(webview) = app.get_webview(label) {
        set_media_active(&webview, false);
        match hide_checked(app, label) {
          Ok(()) => {}
          // Р В РЎС›Р В Р’В°Р В РІвЂћвЂ“Р В РЎВР В Р’В°Р РЋРЎвЂњР РЋРІР‚С™: Р В РЎвЂќР В РЎвЂўР В РЎВР В Р’В°Р В Р вЂ¦Р В РўвЂР В Р’В° Р РЋР С“Р В РЎвЂќР РЋР вЂљР РЋРІР‚в„–Р РЋРІР‚С™Р В РЎвЂР РЋР РЏ Р РЋРЎвЂњР В Р’В¶Р В Р’Вµ Р РЋР С“Р РЋРІР‚С™Р В РЎвЂўР В РЎвЂР РЋРІР‚С™ Р В Р вЂ  Р В РЎвЂўР РЋРІР‚РЋР В Р’ВµР РЋР вЂљР В Р’ВµР В РўвЂР В РЎвЂ Р В РЎвЂ“Р В Р’В»Р В Р’В°Р В Р вЂ Р В Р вЂ¦Р В РЎвЂўР В РЎвЂ“Р В РЎвЂў Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР В РЎвЂќР В Р’В°, Р РЋРІвЂљВ¬Р В Р’В°Р РЋР вЂљР В РЎвЂР В Р вЂ¦Р В РЎвЂ“ Р В Р вЂ¦Р В Р’Вµ Р РЋР С“Р РЋР вЂљР РЋРІР‚в„–Р В Р вЂ Р В Р’В°Р В Р’ВµР В РЎВ
          Err(error @ WebviewOpError::Timeout(_)) => {
            log::warn!("[MultiApp] Share overlay: hiding {label} timed out, continuing: {error}");
          }
          Err(error) => {
            log::warn!("[MultiApp] Share overlay could not hide {label}: {error}");
            set_social_overlay_flag(false);
            let _ = set_social_overlay(app, false);
            return Err("SHARE_OVERLAY_FAILED".to_string());
          }
        }
      }
    }
    return Ok(());
  }
  set_social_overlay_flag(false);
  let active = get_active_app();
  let label = match active.as_str() { X_APP => X_WEBVIEW_LABEL, INSTAGRAM_APP => INSTAGRAM_WEBVIEW_LABEL, _ => { set_social_overlay_flag(false); return Ok(()); } };
  let can_show = if active == X_APP { !X_WAITING_TO_SHOW.load(Ordering::Acquire) && get_service_load_state(active.as_str()) != "auth-required" } else { !INSTAGRAM_WAITING_TO_SHOW.load(Ordering::Acquire) };
  if can_show && can_present_social(app) {
    if let Some(webview) = app.get_webview(label) {
      sleep::wake(app, get_service_for_label(label));
      match show_checked(app, label) {
        Ok(()) => {}
        Err(error @ WebviewOpError::Timeout(_)) => {
          log::warn!("[MultiApp] Share overlay: restoring {label} timed out, continuing: {error}");
        }
        Err(error) => {
          log::warn!("[MultiApp] Share overlay could not restore {label}: {error}");
          return Err("SHARE_OVERLAY_FAILED".to_string());
        }
      }
      set_media_active(&webview, true);
    }
  }
  set_social_overlay_flag(false);
  Ok(())
}

pub(crate) fn install_browser_native_hooks(webview: &tauri::Webview) -> Result<(), String> {
  downloads::install(webview, TELEGRAM_APP)
}

pub(crate) fn release_browser_native_hooks(webview: &tauri::Webview) -> Result<(), String> {
  downloads::release(webview)
}

pub(crate) fn release_browser_native_hooks_by_label(app: &AppHandle, label: &str) -> Result<(), String> {
  let main = app.get_webview("main").ok_or("MEDIA_NATIVE_HOOK_FAILED")?;
  downloads::release_by_label(&main, label.to_string())
}

pub(crate) fn install_main_native_hooks(window: &tauri::WebviewWindow) -> Result<(), String> {
  downloads::install(window.as_ref(), TELEGRAM_APP)
}

#[tauri::command]
pub(crate) fn relay_media_download_file_name(webview: tauri::Webview, file_name: String) -> Result<String, String> {
  crate::shell_state::require_main(&webview)?;
  downloads::safe_file_name(&file_name)
}

#[tauri::command(async)]
pub(crate) fn relay_media_download_prepare(webview: tauri::Webview, app_handle: AppHandle, url: String, file_name: String, source_url: Option<String>) -> Result<String, String> {
  crate::shell_state::require_main(&webview)?;
  downloads::prepare_download(&app_handle, url, file_name, source_url)
}

fn default_x_following_only() -> bool { true }

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SocialNotificationSettings {
  telegram_enabled: Option<bool>,
  x_enabled: bool,
  #[serde(default = "default_x_following_only")] x_following_only: bool,
  instagram_enabled: bool,
  volume: u8,
}

#[tauri::command]
pub(crate) fn multi_set_content_visible(
  webview: tauri::Webview,
  app_handle: AppHandle,
  generation: u64,
  locked: bool,
  visible: bool,
  bounds: Option<AppBounds>,
  notification_settings: Option<SocialNotificationSettings>,
) -> Result<bool, String> {
  crate::shell_state::require_main(&webview)?;
  let app = app_handle.clone();
  run_on_main(&app_handle, move || {
    let was_locked = crate::platform::workspace_privacy::is_locked();
    if !crate::platform::workspace_privacy::set_visibility(generation, locked, visible) {
      return Ok(false);
    }
    if locked && !was_locked {
      for service in [X_APP, INSTAGRAM_APP] { reset_notification_retry(service); }
    }
    if let Some(settings) = notification_settings {
      #[cfg(windows)]
      let notification_smoke = crate::notifications::notification_smoke_enabled();
      #[cfg(not(windows))]
      let notification_smoke = false;
      let delivers_notifications = !crate::is_research_headless()
        && (!crate::is_background_control() || notification_smoke);
      let x_enabled = delivers_notifications && settings.x_enabled;
      let instagram_enabled = delivers_notifications && settings.instagram_enabled;
      #[cfg(windows)]
      crate::notifications::set_notice_settings(
        &app, settings.telegram_enabled, x_enabled, settings.x_following_only, instagram_enabled, settings.volume,
      );
      #[cfg(not(windows))]
      let _ = (settings.telegram_enabled, settings.x_following_only, settings.volume);
      let changed = sleep::set_notification_services(&app, x_enabled, instagram_enabled, was_locked != locked);
      #[cfg(windows)]
      for (service, enabled, changed) in [(X_APP, x_enabled, changed.0), (INSTAGRAM_APP, instagram_enabled, changed.1)] {
        if !enabled && changed {
          reset_notification_retry(service);
        } else if enabled && !locked && (was_locked || changed) {
          start_notification_service(&app, service);
        }
      }
      #[cfg(not(windows))]
      let _ = changed;
    }

    if !crate::platform::workspace_privacy::allows_native_content() {
      let mut covered = cover_workspace_views(&app);
      #[cfg(windows)]
      let history_cleared = !locked || crate::notifications::clear_for_workspace_lock(&app);
      for label in [X_WEBVIEW_LABEL, INSTAGRAM_WEBVIEW_LABEL] {
        if let Some(view) = app.get_webview(label) {
          set_media_active(&view, false);
          covered &= park_webview(&view, locked).is_ok();
        }
      }
      if locked {
        for (label, window) in app.windows() {
          if label.starts_with("x-auth-") || label.starts_with("instagram-auth-") {
            covered &= park_window(&window);
          }
        }
      }
      if !crate::should_avoid_foreground() { let _ = webview.set_focus(); }
      if !covered {
        if locked && let Some(main) = app.get_window("main") {
          let _ = main.hide();
          let _ = main.destroy();
        }
        return Err("MEDIA_CONTENT_VISIBILITY_FAILED".into());
      }
      #[cfg(windows)]
      if !history_cleared { return Err("NOTIFICATION_HISTORY_CLEANUP_PENDING".into()); }
      return Ok(true);
    }

    let restored = (|| {
      if let Some(bounds) = bounds {
        apply_active_bounds(&app, bounds)?;
      }
      restore_native_content(&app)
    })();
    if let Err(error) = restored {
      crate::platform::workspace_privacy::keep_covered();
      return Err(error);
    }
    Ok(true)
  }).map_err(String::from)?
}

#[tauri::command]
pub(crate) fn relay_media_operation_source(webview: tauri::Webview, app_handle: AppHandle, id: String) -> Result<(), String> {
  crate::shell_state::require_main(&webview)?;
  let (service, source) = crate::media::media_operations::operation_source(&app_handle, &id)?;
  if has_social_overlay() { return Err("SHARE_BUSY".into()); }
  if !crate::platform::workspace_privacy::allows_native_content() { return Err("MEDIA_OPERATIONS_OPEN".into()); }
  if get_active_app() != service { return Err("MEDIA_SOURCE_SERVICE_INACTIVE".into()); }
  if service == TELEGRAM_APP {
    return app_handle.emit_to("main", "relay-media-source", serde_json::json!({
      "operationId": id, "service": service, "url": source,
    })).map_err(|_| "MEDIA_SOURCE_UNAVAILABLE".into());
  }
  let service = match service.as_str() {
    X_APP => X_APP,
    INSTAGRAM_APP => INSTAGRAM_APP,
    _ => return Err("MEDIA_SOURCE_DENIED".into()),
  };
  let target = app_handle.get_webview(get_service_label(service)).ok_or("MEDIA_SOURCE_UNAVAILABLE")?;
  let source = Url::parse(&source).map_err(|_| "MEDIA_SOURCE_DENIED")?;
  sleep::wake(&app_handle, service);
  service_auto_retry(service).reset();
  begin_service_load(&app_handle, service);
  if target.navigate(source).is_err() {
    emit_service_error(&app_handle, service, "The media source could not be opened".into());
    return Err("MEDIA_SOURCE_UNAVAILABLE".into());
  }
  Ok(())
}

fn restore_native_content(app: &AppHandle) -> Result<(), String> {
  if !can_present_social(app) { return Ok(()); }
  let active = get_active_app();
  let can_show = !get_service_waiting_flag(active.as_str()).load(Ordering::Acquire)
    && get_service_load_state(active.as_str()) != "auth-required";
  let label = match active.as_str() {
    X_APP => X_WEBVIEW_LABEL,
    INSTAGRAM_APP => INSTAGRAM_WEBVIEW_LABEL,
    _ => return Ok(()),
  };
  if can_show {
    if let Some(view) = app.get_webview(label) {
      show_checked(app, label).map_err(|_| "MEDIA_CONTENT_VISIBILITY_FAILED")?;
      set_media_active(&view, true);

    }
  }
  Ok(())
}

/// Р В РІР‚СљР В Р’В»Р В Р’В°Р В Р вЂ Р В Р вЂ¦Р В РЎвЂўР В Р’Вµ Р В РЎвЂўР В РЎвЂќР В Р вЂ¦Р В РЎвЂў Р РЋР С“Р В Р вЂ Р РЋРІР‚ВР РЋР вЂљР В Р вЂ¦Р РЋРЎвЂњР РЋРІР‚С™Р В РЎвЂў, Р РЋРЎвЂњР В Р’В±Р РЋР вЂљР В Р’В°Р В Р вЂ¦Р В РЎвЂў Р В Р вЂ  Р РЋРІР‚С™Р РЋР вЂљР В Р’ВµР В РІвЂћвЂ“ Р В РЎвЂР В Р’В»Р В РЎвЂ Р В РЎвЂ”Р В РЎвЂўР В РЎвЂќР В Р’В°Р В Р’В·Р В Р’В°Р В Р вЂ¦Р В РЎвЂў Р РЋР С“Р В Р вЂ¦Р В РЎвЂўР В Р вЂ Р В Р’В°: Р В Р’В·Р В Р’В°Р В РЎвЂ”Р РЋРЎвЂњР РЋР С“Р В РЎвЂќР В Р’В°Р В Р’ВµР РЋРІР‚С™ Р В РЎвЂР В Р’В»Р В РЎвЂ Р В РЎвЂўР РЋРІР‚С™Р В РЎВР В Р’ВµР В Р вЂ¦Р РЋР РЏР В Р’ВµР РЋРІР‚С™ Р РЋР С“Р В РЎвЂўР В Р вЂ¦ Р РЋР С“Р В РЎвЂќР РЋР вЂљР РЋРІР‚в„–Р РЋРІР‚С™Р РЋРІР‚в„–Р РЋРІР‚В¦ WebView.
pub fn refresh_main_window_visibility(app_handle: &AppHandle) {
  let Some(main_window) = app_handle.get_window("main") else { return; };
  if is_window_hidden(&main_window) { on_main_window_hidden(app_handle) } else { on_main_window_shown(app_handle) }
}

fn is_window_hidden(window: &tauri::Window) -> bool {
  recovery::is_window_hidden(window.is_minimized().unwrap_or(false), window.is_visible().unwrap_or(false))
}

fn can_present_social(app: &AppHandle) -> bool {
  !SOCIAL_MAIN_HIDDEN.load(Ordering::Acquire)
    && crate::platform::workspace_privacy::allows_native_content()
    && !has_social_overlay()
    && app.get_window("main").is_some_and(|main| !is_window_hidden(&main))
}

pub fn on_main_window_hidden(app_handle: &AppHandle) {
  let was_hidden = SOCIAL_MAIN_HIDDEN.swap(true, Ordering::AcqRel);
  sleep::schedule(app_handle, TELEGRAM_APP);
  let active = get_active_app();
  if let Some(service) = match active.as_str() {
    X_APP => Some(X_APP),
    INSTAGRAM_APP => Some(INSTAGRAM_APP),
    _ => None,
  } {
    let label = get_service_label(service);
    if !was_hidden && let Some(webview) = app_handle.get_webview(label) {
      // Р В Р Р‹Р В РЎвЂќР РЋР вЂљР РЋРІР‚в„–Р В Р вЂ Р В Р’В°Р В Р’ВµР В РЎВ Р В РЎвЂќР В РЎвЂўР В Р вЂ¦Р РЋРІР‚С™Р РЋР вЂљР В РЎвЂўР В Р’В»Р В Р’В»Р В Р’ВµР РЋР вЂљ, Р В РЎвЂўР РЋР С“Р РЋРІР‚С™Р В Р’В°Р В Р вЂ Р В Р’В»Р РЋР РЏР РЋР РЏ Р РЋР С“Р РЋРІР‚С™Р РЋР вЂљР В Р’В°Р В Р вЂ¦Р В РЎвЂР РЋРІР‚В Р РЋРЎвЂњ Р В РЎвЂ Р В РЎвЂўР В Р’В±Р РЋР вЂљР В Р’В°Р В Р’В±Р В РЎвЂўР РЋРІР‚С™Р РЋРІР‚РЋР В РЎвЂР В РЎвЂќР В РЎвЂ Р РЋРЎвЂњР В Р вЂ Р В Р’ВµР В РўвЂР В РЎвЂўР В РЎВР В Р’В»Р В Р’ВµР В Р вЂ¦Р В РЎвЂР В РІвЂћвЂ“ Р РЋР вЂљР В Р’В°Р В Р’В±Р В РЎвЂўР РЋРІР‚С™Р В Р’В°Р РЋР вЂ№Р РЋРІР‚В°Р В РЎвЂР В РЎВР В РЎвЂ.
      set_media_active(&webview, false);
      if let Err(error) = hide_checked(app_handle, label) {
        log::warn!("[MultiApp] {service} could not hide with main window: {error}");
      }
    }
    sleep::schedule(app_handle, service);
  }
  refresh_notification_retries(app_handle);
}

pub fn on_main_window_shown(app_handle: &AppHandle) {
  let was_hidden = SOCIAL_MAIN_HIDDEN.swap(false, Ordering::AcqRel);
  sleep::wake(app_handle, TELEGRAM_APP);
  match get_active_app().as_str() {
    X_APP => sleep::wake(app_handle, X_APP),
    INSTAGRAM_APP => sleep::wake(app_handle, INSTAGRAM_APP),
    _ => {}
  }
  if was_hidden && let Err(error) = restore_native_content(app_handle) {
    log::warn!("[MultiApp] Could not restore the active service with main window: {error}");
  }
  refresh_notification_retries(app_handle);
}

/// Р В Р’В Р В Р’В°Р В Р’В·Р В РЎВР В Р’ВµР РЋР вЂљ Р В РЎвЂ“Р В Р’В»Р В Р’В°Р В Р вЂ Р В Р вЂ¦Р В РЎвЂўР В РЎвЂ“Р В РЎвЂў Р В РЎвЂўР В РЎвЂќР В Р вЂ¦Р В Р’В° Р РЋР С“Р В Р’ВµР В РІвЂћвЂ“Р РЋРІР‚РЋР В Р’В°Р РЋР С“ Р В Р вЂ¦Р РЋРЎвЂњР В Р’В»Р В Р’ВµР В Р вЂ Р В РЎвЂўР В РІвЂћвЂ“ Р В РЎвЂР В Р’В»Р В РЎвЂ Р В РЎвЂўР В РЎвЂќР В Р вЂ¦Р В РЎвЂў Р РЋР С“Р В Р вЂ Р РЋРІР‚ВР РЋР вЂљР В Р вЂ¦Р РЋРЎвЂњР РЋРІР‚С™Р В РЎвЂў: bounds Р В РЎвЂ”Р В Р’ВµР РЋР вЂљР В Р’ВµР РЋР С“Р РЋРІР‚РЋР В РЎвЂР РЋРІР‚С™Р РЋРІР‚в„–Р В Р вЂ Р В Р’В°Р РЋРІР‚С™Р РЋР Р‰ Р В Р вЂ¦Р В Р’ВµР В Р’В»Р РЋР Р‰Р В Р’В·Р РЋР РЏ.
fn main_window_resize_is_ignorable(main_window: &tauri::Window) -> bool {
  let size = main_window.inner_size().unwrap_or_default();
  recovery::should_ignore_resize(main_window.is_minimized().unwrap_or(false), size.width, size.height)
}

pub fn on_main_window_resize(app_handle: &AppHandle) {
  // Р В Р’В Р В Р’В°Р В Р’В·Р В РЎВР В Р’ВµР РЋР вЂљ Р В РўвЂР В РЎвЂўР РЋРІР‚РЋР В Р’ВµР РЋР вЂљР В Р вЂ¦Р В Р’ВµР В РЎвЂ“Р В РЎвЂў Р В РЎвЂўР В РЎвЂќР В Р вЂ¦Р В Р’В° Р В Р’В·Р В Р’В°Р В РўвЂР В Р’В°Р РЋРІР‚ВР РЋРІР‚С™Р РЋР С“Р РЋР РЏ Р В РЎвЂ”Р РЋР вЂљР РЋР РЏР В РЎВР В РЎвЂўР РЋРЎвЂњР В РЎвЂ“Р В РЎвЂўР В Р’В»Р РЋР Р‰Р В Р вЂ¦Р В РЎвЂР В РЎвЂќР В РЎвЂўР В РЎВ Р РЋР вЂљР В Р’В°Р В Р’В±Р В РЎвЂўР РЋРІР‚РЋР В Р’ВµР В РЎвЂ“Р В РЎвЂў Р В РЎВР В Р’ВµР РЋР С“Р РЋРІР‚С™Р В Р’В°.
  refresh_main_window_visibility(app_handle);
}

fn can_prewarm(app: &AppHandle, window: &tauri::Window) -> bool {
  crate::platform::workspace_privacy::allows_native_content()
    && (is_smoke_test()
      || window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(true))
    && app.get_webview("main").is_some()
}

#[tauri::command]
pub async fn multi_prewarm_x(
  app_handle: AppHandle,
  bounds: Option<AppBounds>,
) -> Result<(), String> {
  prewarm_service(&app_handle, X_APP, bounds, false)
}

#[tauri::command]
pub async fn multi_prewarm_instagram(
  app_handle: AppHandle,
  bounds: Option<AppBounds>,
) -> Result<(), String> {
  prewarm_service(&app_handle, INSTAGRAM_APP, bounds, false)
}

#[cfg(windows)]
fn start_notification_service(app: &AppHandle, service: &'static str) {
  static IG_STAGGERED: AtomicBool = AtomicBool::new(false);
  static X_STAGGERED: AtomicBool = AtomicBool::new(false);
  let initial_delay = if service == X_APP && !X_STAGGERED.swap(true, Ordering::AcqRel) {
    Duration::from_secs(7)
  } else if service == INSTAGRAM_APP && !IG_STAGGERED.swap(true, Ordering::AcqRel) {
    Duration::from_secs(5)
  } else {
    Duration::ZERO
  };
  let app = app.clone();
  std::thread::spawn(move || {
    if !initial_delay.is_zero() {
      std::thread::sleep(initial_delay);
      if app.get_webview(get_service_label(service)).is_some() {
        return;
      }
    }
    for delay in [Duration::ZERO, recovery::AUTO_RETRY_DELAY] {
      if !delay.is_zero() {
        std::thread::sleep(delay);
      }
      match prewarm_service(&app, service, None, true) {
        Ok(()) => return,
        Err(error) => log::warn!("[MultiApp] {service} could not start notifications: {error}"),
      }
    }
  });
}

fn prewarm_service(
  app: &AppHandle,
  service: &'static str,
  bounds: Option<AppBounds>,
  for_notifications: bool,
) -> Result<(), String> {
  let _guard = WEBVIEW_CREATION_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
  if for_notifications {
    if !can_start_notification_service(service) { return Ok(()); }
    // Р В РІР‚в„ў Р РЋРІР‚С›Р В РЎвЂўР В Р вЂ¦Р В Р’Вµ Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂќР РЋР вЂљР РЋРІР‚в„–Р В Р вЂ Р В Р’В°Р В Р’ВµР РЋРІР‚С™Р РЋР С“Р РЋР РЏ Р РЋРІР‚С™Р В РЎвЂўР В Р’В»Р РЋР Р‰Р В РЎвЂќР В РЎвЂў Р РЋР вЂљР В Р’В°Р В Р вЂ¦Р В Р’ВµР В Р’Вµ Р РЋР С“Р В РЎвЂўР В Р’В·Р В РўвЂР В Р’В°Р В Р вЂ¦Р В Р вЂ¦Р РЋРІР‚в„–Р В РІвЂћвЂ“ Р В РЎвЂ”Р РЋР вЂљР В РЎвЂўР РЋРІР‚С›Р В РЎвЂР В Р’В»Р РЋР Р‰
    if !get_service_data_directory(app, service)?.is_dir() { return Ok(()); }
  }
  let label = get_service_label(service);
  if app.get_webview(label).is_some() {
    if for_notifications { arm_notification_retry(app, service); }
    return Ok(());
  }

  let main_window = app
    .get_window("main")
    .ok_or_else(|| "Main window not found".to_string())?;
  let bounds = if for_notifications {
    // Р В Р Р‹Р В Р вЂ Р РЋРІР‚ВР РЋР вЂљР В Р вЂ¦Р РЋРЎвЂњР РЋРІР‚С™Р В РЎвЂўР В Р’Вµ Р В РЎвЂўР В РЎвЂќР В Р вЂ¦Р В РЎвЂў Р В РЎВР В РЎвЂўР В Р’В¶Р В Р’ВµР РЋРІР‚С™ Р В Р вЂ Р В Р’ВµР РЋР вЂљР В Р вЂ¦Р РЋРЎвЂњР РЋРІР‚С™Р РЋР Р‰ Р В Р вЂ¦Р РЋРЎвЂњР В Р’В»Р В Р’ВµР В Р вЂ Р РЋРЎвЂњР РЋР вЂ№ Р В РЎвЂќР В Р’В»Р В РЎвЂР В Р’ВµР В Р вЂ¦Р РЋРІР‚С™Р РЋР С“Р В РЎвЂќР РЋРЎвЂњР РЋР вЂ№ Р В РЎвЂўР В Р’В±Р В Р’В»Р В Р’В°Р РЋР С“Р РЋРІР‚С™Р РЋР Р‰
    get_x_bounds().unwrap_or(AppBounds { x: 0, y: 0, width: 960, height: 640 })
  } else {
    if !can_prewarm(app, &main_window) { return Ok(()); }
    let requested = bounds.or_else(get_x_bounds).unwrap_or_else(|| default_x_bounds(&main_window));
    resolve_x_bounds(&main_window, requested)?
  };
  let result = create_social_webview(app, service, &main_window, bounds, true);
  if let Err(error) = result {
    if for_notifications {
      // Р В Р Р‹Р В РЎвЂўР В Р’В·Р В РўвЂР В Р’В°Р В Р вЂ¦Р В РЎвЂР В Р’Вµ Р В РЎВР В РЎвЂўР В Р’В¶Р В Р’ВµР РЋРІР‚С™ Р В РЎвЂўР РЋР С“Р РЋРІР‚С™Р В Р’В°Р В Р вЂ¦Р В РЎвЂўР В Р вЂ Р В РЎвЂР РЋРІР‚С™Р РЋР Р‰Р РЋР С“Р РЋР РЏ Р В РЎвЂ”Р В РЎвЂўР РЋР С“Р В Р’В»Р В Р’Вµ Р РЋР вЂљР В Р’ВµР В РЎвЂ“Р В РЎвЂР РЋР С“Р РЋРІР‚С™Р РЋР вЂљР В Р’В°Р РЋРІР‚В Р В РЎвЂР В РЎвЂ WebView, Р В Р вЂ¦Р В РЎвЂў Р В РўвЂР В РЎвЂў Р В РЎвЂ”Р В РЎвЂўР В РўвЂР В РЎвЂќР В Р’В»Р РЋР вЂ№Р РЋРІР‚РЋР В Р’ВµР В Р вЂ¦Р В РЎвЂР РЋР РЏ Р В РЎвЂўР В Р’В±Р РЋР вЂљР В Р’В°Р В Р’В±Р В РЎвЂўР РЋРІР‚С™Р РЋРІР‚РЋР В РЎвЂР В РЎвЂќР В РЎвЂўР В Р вЂ 
      close_service_webview(app, service);
      emit_service_error(app, service, error.clone());
    }
    return Err(error);
  }
  if !for_notifications { store_x_bounds(bounds); }
  if get_active_app() != service {
    sleep::schedule(app, service);
  }
  Ok(())
}

fn can_start_notification_service(service: &str) -> bool {
  sleep::keeps_notifications_active(service) && !crate::platform::workspace_privacy::is_locked()
}

#[tauri::command]
pub async fn multi_set_active_app(
  app_handle: AppHandle,
  app: String,
  bounds: Option<AppBounds>,
) -> Result<(), String> {
  if has_social_overlay() { return Err("SHARE_BUSY".to_string()); }
  if crate::platform::workspace_privacy::is_locked() { return Err("WORKSPACE_LOCKED".into()); }
  let _guard = WEBVIEW_CREATION_LOCK
    .lock()
    .unwrap_or_else(|p| p.into_inner());
  if crate::platform::workspace_privacy::is_locked() { return Err("WORKSPACE_LOCKED".into()); }
  if app == X_APP || app == INSTAGRAM_APP {
    let shell = app_handle.clone();
    if !run_on_main(&app_handle, move || cover_workspace_views(&shell))? {
      return Err("MEDIA_CONTENT_VISIBILITY_FAILED".into());
    }
  }
  let result = match app.as_str() {
    X_APP => activate_social(&app_handle, X_APP, bounds),
    INSTAGRAM_APP => activate_social(&app_handle, INSTAGRAM_APP, bounds),
    TELEGRAM_APP => activate_telegram(&app_handle),
    _ => Err(format!("Unknown app: {app}")),
  };

  if let Err(message) = &result {
    if app == X_APP || app == INSTAGRAM_APP {
      for label in [X_WEBVIEW_LABEL, INSTAGRAM_WEBVIEW_LABEL] {
        if let Some(webview) = app_handle.get_webview(label) {
          set_media_active(&webview, false);
          let _ = webview.hide();
        }
      }
      set_active_app(&app);
      emit_service_error(&app_handle, &app, message.clone());
    }
  }

  refresh_notification_retries(&app_handle);
  result
}

#[tauri::command]
pub fn multi_update_x_bounds(
  app_handle: AppHandle, bounds: AppBounds, app: Option<String>,
) -> Result<(), String> {
  let shell = app_handle.clone();
  let result = run_on_main(&app_handle, move || {
    if app.is_some_and(|requested| requested != get_active_app()) {
      return Ok(());
    }
    apply_active_bounds(&shell, bounds)
  }).map_err(String::from).and_then(|result| result);

  if let Err(message) = &result {
    let active = get_active_app();
    if active == X_APP || active == INSTAGRAM_APP {
      emit_service_error(&app_handle, &active, message.clone());
    }
  }

  result
}

fn apply_active_bounds(app: &AppHandle, requested: AppBounds) -> Result<(), String> {
  let active = get_active_app();
  if active == TELEGRAM_APP { return Ok(()); }

  let main = app.get_window("main").ok_or("Main window not found")?;
  if main_window_resize_is_ignorable(&main) { return Ok(()); }

  let bounds = resolve_x_bounds(&main, requested)?;
  if get_x_bounds() == Some(bounds) { return Ok(()); }

  apply_webview_bounds(app, get_service_label(&active), bounds)?;
  store_x_bounds(bounds);
  Ok(())
}

fn open_service_login_in_browser(app_handle: AppHandle, service: &'static str) -> Result<(), String> {
  if get_active_app() != service {
    return Err("The sign-in service is not active".to_string());
  }
  multi_open_external(app_handle, service_login_url(service).into())
}

#[tauri::command]
pub fn multi_open_external(app_handle: AppHandle, url: String) -> Result<(), String> {
  use tauri_plugin_shell::ShellExt;

  let url = validate_remote_url(&url)?;
  #[allow(deprecated)]
  app_handle
    .shell()
    .open(url.as_str(), None)
    .map_err(|error| format!("Failed to open external URL: {error}"))
}

fn activate_telegram(app_handle: &AppHandle) -> Result<(), String> {
  let main_window = app_handle
    .get_window("main")
    .ok_or_else(|| "Main window not found".to_string())?;

  sleep::wake(app_handle, TELEGRAM_APP);
  if let Some(webview) = app_handle.get_webview(X_WEBVIEW_LABEL) {
    set_media_active(&webview, false);
    let _ = hide_checked(app_handle, X_WEBVIEW_LABEL);
    sleep::schedule(app_handle, X_APP);
  }
  if let Some(ig_webview) = app_handle.get_webview(INSTAGRAM_WEBVIEW_LABEL) {
    set_media_active(&ig_webview, false);
    let _ = hide_checked(app_handle, INSTAGRAM_WEBVIEW_LABEL);
    sleep::schedule(app_handle, INSTAGRAM_APP);
  }

  if !crate::should_avoid_foreground() {
    main_window
      .set_focus()
      .map_err(|error| format!("Failed to focus Telegram: {error}"))?;
  }

  set_active_app(TELEGRAM_APP);
  Ok(())
}

fn get_service_label(service: &str) -> &'static str {
  if service == X_APP { X_WEBVIEW_LABEL } else { INSTAGRAM_WEBVIEW_LABEL }
}

fn get_service_for_label(label: &str) -> &'static str {
  if label == X_WEBVIEW_LABEL { X_APP } else { INSTAGRAM_APP }
}

fn get_service_waiting_flag(service: &str) -> &'static AtomicBool {
  if service == X_APP { &X_WAITING_TO_SHOW } else { &INSTAGRAM_WAITING_TO_SHOW }
}

fn get_service_watchdog(service: &str) -> &'static ServiceLoadWatchdog {
  if service == X_APP { &X_LOAD_WATCHDOG } else { &INSTAGRAM_LOAD_WATCHDOG }
}

fn service_load_timeout(service: &str) -> Duration {
  if service == X_APP { X_LOAD_TIMEOUT } else { SERVICE_LOAD_TIMEOUT }
}

fn is_service_foreground(app: &AppHandle, service: &str) -> bool {
  get_active_app() == service && app.get_window("main").is_some_and(|window| {
    !is_window_hidden(&window) && window.is_focused().unwrap_or(false)
  })
}

fn has_service_auth_window(app: &AppHandle, service: &str) -> bool {
  let prefix = format!("{service}-auth-");
  app.webview_windows().keys().any(|label| label.starts_with(&prefix))
}

fn can_retry_notification_service(app: &AppHandle, service: &str) -> bool {
  can_start_notification_service(service) && !is_service_foreground(app, service)
    && !has_service_auth_window(app, service)
}

pub(crate) fn refresh_notification_retries(app: &AppHandle) {
  for service in [X_APP, INSTAGRAM_APP] {
    if get_service_load_state(service) != "error" { continue; }
    if is_service_foreground(app, service) {
      cancel_notification_retry(service);
    } else {
      arm_notification_retry(app, service);
    }
  }
}

fn arm_notification_retry(app: &AppHandle, service: &'static str) {
  if get_service_load_state(service) != "error" || !can_retry_notification_service(app, service)
    || app.get_webview(get_service_label(service)).is_none() { return; }
  get_service_watchdog(service).arm_retry(Instant::now());
}

fn cancel_notification_retry(service: &str) {
  get_service_watchdog(service).cancel_retry();
}

fn reset_notification_retry(service: &str) {
  get_service_watchdog(service).reset_retry();
}

fn begin_service_load(app_handle: &AppHandle, service: &'static str) {
  service_load_timer(service).begin(Instant::now());
  let app_for_worker = app_handle.clone();
  get_service_watchdog(service).begin_load(Instant::now() + service_load_timeout(service), || {
    std::thread::spawn(move || watch_service_load(&app_for_worker, service));
  });
  get_service_waiting_flag(service).store(true, Ordering::Release);
  if let Some(webview) = app_handle.get_webview(get_service_label(service)) {
    set_media_active(&webview, false);
    let _ = webview.hide();
  }
  emit_service_status(app_handle, service, "loading");
}

fn cancel_service_load_deadline(service: &str) -> u64 {
  get_service_watchdog(service).cancel_deadline()
}

fn current_load_generation(service: &str) -> u64 {
  get_service_watchdog(service).load_generation()
}

/// Р В РЎвЂєР РЋРІР‚С™Р В РЎвЂќР РЋР вЂљР РЋРІР‚в„–Р РЋРІР‚С™Р В Р’В°Р РЋР РЏ Р В Р вЂ Р В РЎвЂќР В Р’В»Р В Р’В°Р В РўвЂР В РЎвЂќР В Р’В° Р В РЎвЂ”Р В РЎвЂўР В Р’В»Р РЋРЎвЂњР РЋРІР‚РЋР В Р’В°Р В Р’ВµР РЋРІР‚С™ Р В РЎвЂўР В РўвЂР В РЎвЂР В Р вЂ¦ Р В Р’В±Р РЋРІР‚в„–Р РЋР С“Р РЋРІР‚С™Р РЋР вЂљР РЋРІР‚в„–Р В РІвЂћвЂ“ Р В РЎвЂ”Р В РЎвЂўР В Р вЂ Р РЋРІР‚С™Р В РЎвЂўР РЋР вЂљ, Р РЋРІР‚С›Р В РЎвЂўР В Р вЂ¦Р В РЎвЂўР В Р вЂ Р В Р’В°Р РЋР РЏ Р В Р вЂ Р В РЎвЂќР В Р’В»Р В Р’В°Р В РўвЂР В РЎвЂќР В Р’В° Р РЋРЎвЂњР В Р вЂ Р В Р’ВµР В РўвЂР В РЎвЂўР В РЎВР В Р’В»Р В Р’ВµР В Р вЂ¦Р В РЎвЂР В РІвЂћвЂ“ Р В Р’В¶Р В РўвЂР РЋРІР‚ВР РЋРІР‚С™ Р В РЎвЂ”Р В РЎвЂў Р РЋР вЂљР В Р’В°Р РЋР С“Р В РЎвЂ”Р В РЎвЂР РЋР С“Р В Р’В°Р В Р вЂ¦Р В РЎвЂР РЋР вЂ№
fn handle_load_failure(app_handle: &AppHandle, service: &'static str, message: String) {
  if get_service_load_state(service) != "loading" { return; }
  if is_service_foreground(app_handle, service) && !crate::platform::workspace_privacy::is_locked()
    && !has_service_auth_window(app_handle, service)
    && app_handle.get_webview(get_service_label(service)).is_some()
    && service_auto_retry(service).take()
  {
    let generation = cancel_service_load_deadline(service);
    log::warn!("[MultiApp] {service} load failed ({message}); reloading in {} s", recovery::AUTO_RETRY_DELAY.as_secs());
    let app = app_handle.clone();
    std::thread::spawn(move || {
      std::thread::sleep(recovery::AUTO_RETRY_DELAY);
      let app_for_main = app.clone();
      let _ = app.run_on_main_thread(move || {
        if current_load_generation(service) != generation || get_service_load_state(service) != "loading" {
          return;
        }
        if is_service_foreground(&app_for_main, service) && !crate::platform::workspace_privacy::is_locked()
          && !has_service_auth_window(&app_for_main, service)
          && let Some(view) = app_for_main.get_webview(get_service_label(service)) {
          sleep::wake(&app_for_main, service);
          begin_service_load(&app_for_main, service);
          if view.reload().is_ok() { return; }
        }
        report_service_load_failure(&app_for_main, service, message);
      });
    });
    return;
  }
  report_service_load_failure(app_handle, service, message);
}

fn report_service_load_failure(app: &AppHandle, service: &'static str, message: String) {
  emit_service_error(app, service, message);
  arm_notification_retry(app, service);
}

fn retry_notification_service(app: &AppHandle, service: &'static str, generation: u64, ticket: u64) {
  let view = app.get_webview(get_service_label(service));
  let allowed = view.is_some() && get_service_load_state(service) == "error" && can_retry_notification_service(app, service);
  if !get_service_watchdog(service).finish_retry(generation, ticket, allowed) { return; }
  let Some(view) = view else { return; };
  sleep::wake(app, service);
  begin_service_load(app, service);
  if let Err(error) = view.reload() {
    report_service_load_failure(app, service, error.to_string());
  }
}

fn watch_service_load(app_handle: &AppHandle, service: &'static str) {
  let watchdog = get_service_watchdog(service);
  loop {
    match watchdog.wait_next() {
      WatchAction::Retry(generation, ticket) => {
        let app = app_handle.clone();
        let _ = app_handle.run_on_main_thread(move || retry_notification_service(&app, service, generation, ticket));
      }
      WatchAction::Timeout(generation, waiting_for_x_controls) => {
        let timeout = if waiting_for_x_controls { X_INTERACTIVE_LOAD_TIMEOUT } else { service_load_timeout(service) };
        let app = app_handle.clone();
        let _ = app_handle.run_on_main_thread(move || {
          if !get_service_watchdog(service).is_timeout_current(generation)
            || get_service_load_state(service) != "loading"
          {
            return;
          }
          if let Some(webview) = app.get_webview(get_service_label(service)) {
            let _ = webview.eval("window.__egoistRelayStopReadyProbe?.(); window.stop();");
          }
          handle_load_failure(&app, service, format!(
            "The service did not become ready within {} seconds", timeout.as_secs(),
          ));
        });
      }
    }
  }
}

fn complete_service_load(app_handle: &AppHandle, service: &'static str) {
  if get_service_load_state(service) != "loading" {
    return;
  }
  cancel_service_load_deadline(service);
  service_auto_retry(service).reset();
  reset_notification_retry(service);
  if let Some(elapsed) = service_load_timer(service).finish(Instant::now()) {
    log::info!("[MultiApp] {service} ready in {} ms", elapsed.as_millis());
  }
  get_service_waiting_flag(service).store(false, Ordering::Release);
  if let Some(webview) = app_handle.get_webview(get_service_label(service)) {
    let is_selected = get_active_app() == service;
    let is_main_hidden = SOCIAL_MAIN_HIDDEN.load(Ordering::Acquire)
      || app_handle.get_window("main").is_none_or(|window| is_window_hidden(&window));
    let is_active = is_selected && can_present_social(app_handle);
    if is_active {
      sleep::wake(app_handle, service);
      let result = show_checked(app_handle, get_service_label(service)).and_then(|_| {
        if crate::should_avoid_foreground() || !can_present_social(app_handle) {
          Ok(())
        } else {
          webview.set_focus().map_err(|error| WebviewOpError::Dead(error.to_string()))
        }
      });
      if let Err(error) = result {
        if error.is_dead() {
          // Р В РЎС™Р РЋРІР‚ВР РЋР вЂљР РЋРІР‚С™Р В Р вЂ Р РЋРІР‚в„–Р В РІвЂћвЂ“ Р В РЎвЂќР В РЎвЂўР В Р вЂ¦Р РЋРІР‚С™Р РЋР вЂљР В РЎвЂўР В Р’В»Р В Р’В»Р В Р’ВµР РЋР вЂљ: Р В РЎвЂ”Р В Р’ВµР РЋР вЂљР В Р’ВµР РЋР С“Р В РЎвЂўР В Р’В·Р В РўвЂР В Р’В°Р РЋРІР‚ВР В РЎВ WebView, Р В Р’В° Р В Р вЂ¦Р В Р’Вµ Р В РЎвЂўР РЋР С“Р РЋРІР‚С™Р В Р’В°Р В Р вЂ Р В Р’В»Р РЋР РЏР В Р’ВµР В РЎВ Р В РЎвЂ”Р РЋРЎвЂњР РЋР С“Р РЋРІР‚С™Р РЋРЎвЂњР РЋР вЂ№ Р В РЎвЂўР В Р’В±Р В Р’В»Р В Р’В°Р РЋР С“Р РЋРІР‚С™Р РЋР Р‰
          spawn_recovery(app_handle, service, format!("show failed after load: {error}"));
        } else {
          // Р В РЎС›Р В Р’В°Р В РІвЂћвЂ“Р В РЎВР В Р’В°Р РЋРЎвЂњР РЋРІР‚С™: WebView, Р РЋР С“Р В РЎвЂќР В РЎвЂўР РЋР вЂљР В Р’ВµР В Р’Вµ Р В Р вЂ Р РЋР С“Р В Р’ВµР В РЎвЂ“Р В РЎвЂў, Р В Р’В¶Р В РЎвЂР В Р вЂ ; Р В РЎвЂ”Р В Р’ВµР РЋР вЂљР В Р’ВµР РЋР С“Р В РЎвЂўР В Р’В·Р В РўвЂР В Р’В°Р В Р вЂ¦Р В РЎвЂР В Р’Вµ Р В Р вЂ¦Р В Р’Вµ Р В Р вЂ¦Р РЋРЎвЂњР В Р’В¶Р В Р вЂ¦Р В РЎвЂў, Р РЋР С“Р В РЎвЂўР В РЎвЂўР В Р’В±Р РЋРІР‚В°Р В Р’В°Р В Р’ВµР В РЎВ Р В РЎвЂўР В Р’В± Р В РЎвЂўР РЋРІвЂљВ¬Р В РЎвЂР В Р’В±Р В РЎвЂќР В Р’Вµ
          log::warn!("[MultiApp] {service} show after load timed out: {error}");
          emit_service_error(app_handle, service, format!("Failed to show the service: {error}"));
        }
        return;
      }
    }
    set_media_active(&webview, is_active);
    // Р В РІР‚вЂќР В Р’В°Р В РЎвЂ“Р РЋР вЂљР РЋРЎвЂњР В Р’В·Р В РЎвЂќР В Р’В° Р РЋР С“Р В РЎвЂќР РЋР вЂљР РЋРІР‚в„–Р РЋРІР‚С™Р В РЎвЂўР В РЎвЂ“Р В РЎвЂў Р РЋР С“Р В Р’ВµР РЋР вЂљР В Р вЂ Р В РЎвЂР РЋР С“Р В Р’В° Р В Р’В·Р В Р’В°Р В РЎвЂќР В РЎвЂўР В Р вЂ¦Р РЋРІР‚РЋР В РЎвЂР В Р’В»Р В Р’В°Р РЋР С“Р РЋР Р‰ Р РЋРЎвЂњР В Р’В¶Р В Р’Вµ Р В РЎвЂ”Р В РЎвЂўР РЋР С“Р В Р’В»Р В Р’Вµ Р РЋРІР‚С™Р В РЎвЂўР В РЎвЂ“Р В РЎвЂў, Р В РЎвЂќР В Р’В°Р В РЎвЂќ Р РЋРІР‚С™Р В Р’В°Р В РІвЂћвЂ“Р В РЎВР В Р’ВµР РЋР вЂљ Р РЋР С“Р В Р вЂ¦Р В Р’В° Р В Р вЂ¦Р В Р’Вµ Р РЋР С“Р РЋР вЂљР В Р’В°Р В Р’В±Р В РЎвЂўР РЋРІР‚С™Р В Р’В°Р В Р’В» Р В РЎвЂР В Р’В»Р В РЎвЂ Р В Р вЂ¦Р В Р’Вµ Р РЋР С“Р РЋРІР‚С™Р В Р’В°Р В Р вЂ Р В РЎвЂР В Р’В»Р РЋР С“Р РЋР РЏ
    if service != TELEGRAM_APP && (!is_selected || is_main_hidden) {
      sleep::schedule(app_handle, service);
    }
  }
  emit_service_status(app_handle, service, "ready");
}

#[cfg(windows)]
fn observe_service_document(service: &str, loaded: &AtomicBool, source: &str) -> bool {
  if !Url::parse(source).is_ok_and(|url| url.scheme() == "https" && is_service_internal_url(service, &url)) {
    return false;
  }
  if !loaded.swap(true, Ordering::AcqRel) && service == X_APP {
    get_service_watchdog(service).observe_x_document();
  }
  true
}

#[cfg(windows)]
fn install_service_load_observers(
  webview: &tauri::Webview,
  service: &'static str,
  ready_token: String,
) -> Result<(), String> {
  use std::sync::Arc;
  use windows_core::Interface;
  use webview2_com::{
    Microsoft::Web::WebView2::Win32::{
      COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
      COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
      COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
      COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED,
      ICoreWebView2_2,
    },
    DOMContentLoadedEventHandler, HistoryChangedEventHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler,
    ProcessFailedEventHandler, SourceChangedEventHandler, WebMessageReceivedEventHandler,
  };
  if let Err(error) = media_context::install(webview, service) {
    log::debug!("[MultiApp] {service} media context listener unavailable: {error}");
  }
  let app = webview.app_handle().clone();
  webview.with_webview(move |platform| {
    let install = || -> windows_core::Result<()> {
      unsafe {
        let core = platform.controller().CoreWebView2()?;
        let navigation_id = Arc::new(AtomicU64::new(0));
        let has_loaded_document = Arc::new(AtomicBool::new(false));
        let starting_id = navigation_id.clone();
        let starting_loaded = has_loaded_document.clone();
        let starting_app = app.clone();
        let mut registration = 0;
        let history_app = app.clone();
        if let Err(error) = core.add_HistoryChanged(&HistoryChangedEventHandler::create(Box::new(move |sender, _| {
          let Some(sender) = sender else { return Ok(()); };
          let mut can_go_back = windows_core::BOOL(0);
          let mut can_go_forward = windows_core::BOOL(0);
          sender.CanGoBack(&mut can_go_back)?;
          sender.CanGoForward(&mut can_go_forward)?;
          let _ = history_app.emit_to("main", "multi-service-history", serde_json::json!({
            "service": service,
            "canGoBack": can_go_back.as_bool(),
            "canGoForward": can_go_forward.as_bool(),
          }));
          Ok(())
        })), &mut registration) {
          log::debug!("[MultiApp] {service} history listener unavailable: {error}");
        }
        core.add_NavigationStarting(&NavigationStartingEventHandler::create(Box::new(move |_, args| {
          let Some(args) = args else { return Ok(()); };
          let mut is_cancelled = false.into();
          args.Cancel(&mut is_cancelled)?;
          if is_cancelled.as_bool() { return Ok(()); }
          let mut next_id = 0;
          args.NavigationId(&mut next_id)?;
          starting_loaded.store(false, Ordering::Release);
          if starting_id.swap(next_id, Ordering::AcqRel) != next_id {
            begin_service_load(&starting_app, service);
          }
          Ok(())
        })), &mut registration)?;
        if let Ok(core_with_dom) = core.cast::<ICoreWebView2_2>() {
          let dom_id = navigation_id.clone();
          let dom_loaded = has_loaded_document.clone();
          let dom_app = app.clone();
          core_with_dom.add_DOMContentLoaded(&DOMContentLoadedEventHandler::create(Box::new(move |sender, args| {
            let (Some(sender), Some(args)) = (sender, args) else { return Ok(()); };
            let mut document_id = 0;
            args.NavigationId(&mut document_id)?;
            if document_id == 0 || document_id != dom_id.load(Ordering::Acquire)
              || get_service_load_state(service) != "loading" { return Ok(()); }
            let mut source = windows_core::PWSTR::null();
            sender.Source(&mut source)?;
            if !observe_service_document(service, &dom_loaded, &webview2_com::take_pwstr(source)) {
              return Ok(());
            }
            if let Some(webview) = dom_app.get_webview(get_service_label(service)) {
              let _ = webview.eval(&format!("window.__egoistRelayProbeReady?.('{document_id}');"));
            }
            Ok(())
          })), &mut registration)?;
        }
        let completed_id = navigation_id.clone();
        let completed_loaded = has_loaded_document.clone();
        let completed_app = app.clone();
        core.add_NavigationCompleted(&NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
          let Some(args) = args else { return Ok(()); };
          let mut finished_id = 0;
          args.NavigationId(&mut finished_id)?;
          let current_id = completed_id.load(Ordering::Acquire);
          if current_id != 0 && current_id != finished_id { return Ok(()); }
          let mut is_success = false.into();
          args.IsSuccess(&mut is_success)?;
          if !is_success.as_bool() {
            let mut error_status = Default::default();
            args.WebErrorStatus(&mut error_status)?;
            if error_status != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
              // Р В РІР‚в„ў Р В Р’В¶Р РЋРЎвЂњР РЋР вЂљР В Р вЂ¦Р В Р’В°Р В Р’В» Р В РЎвЂР В РўвЂР РЋРІР‚ВР РЋРІР‚С™ Р РЋРІР‚С™Р В РЎвЂўР В Р’В»Р РЋР Р‰Р В РЎвЂќР В РЎвЂў Р РЋРІР‚В¦Р В РЎвЂўР РЋР С“Р РЋРІР‚С™ Р В Р’В°Р В РўвЂР РЋР вЂљР В Р’ВµР РЋР С“Р В Р’В°: Р В Р вЂ  Р РЋР С“Р РЋРІР‚С™Р РЋР вЂљР В РЎвЂўР В РЎвЂќР В Р’Вµ Р В Р’В·Р В Р’В°Р В РЎвЂ”Р РЋР вЂљР В РЎвЂўР РЋР С“Р В Р’В° Р В РЎВР В РЎвЂўР В РЎвЂ“Р РЋРЎвЂњР РЋРІР‚С™ Р В Р’В±Р РЋРІР‚в„–Р РЋРІР‚С™Р РЋР Р‰ Р РЋРІР‚С™Р В РЎвЂўР В РЎвЂќР В Р’ВµР В Р вЂ¦Р РЋРІР‚в„–
              let mut host = String::new();
              if let Some(sender) = sender.as_ref() {
                let mut source = windows_core::PWSTR::null();
                if sender.Source(&mut source).is_ok() {
                  host = Url::parse(&webview2_com::take_pwstr(source)).ok()
                    .and_then(|url| url.host_str().map(str::to_string)).unwrap_or_default();
                }
              }
              log::warn!("[MultiApp] {service} navigation failed: WebErrorStatus={} host={host}", error_status.0);
              handle_load_failure(&completed_app, service, format!("The service navigation failed: WebErrorStatus {}", error_status.0));
            }
            return Ok(());
          }
          if get_service_load_state(service) != "loading" { return Ok(()); }
          let Some(sender) = sender else { return Ok(()); };
          let mut source = windows_core::PWSTR::null();
          sender.Source(&mut source)?;
          if !observe_service_document(service, &completed_loaded, &webview2_com::take_pwstr(source)) {
            return Ok(());
          }
          completed_id.store(finished_id, Ordering::Release);
          if let Some(webview) = completed_app.get_webview(get_service_label(service)) {
            let _ = webview.eval(&format!("window.__egoistRelayProbeReady?.('{finished_id}');"));
          }
          Ok(())
        })), &mut registration)?;
        let ready_app = app.clone();
        core.add_WebMessageReceived(&WebMessageReceivedEventHandler::create(Box::new(move |sender, args| {
          let (Some(sender), Some(args)) = (sender, args) else { return Ok(()); };
          if !has_loaded_document.load(Ordering::Acquire) || get_service_load_state(service) != "loading" {
            return Ok(());
          }
          let mut message = windows_core::PWSTR::null();
          if args.TryGetWebMessageAsString(&mut message).is_err() { return Ok(()); }
          let message = webview2_com::take_pwstr(message);
          if message != format!("{ready_token}:{}", navigation_id.load(Ordering::Acquire)) { return Ok(()); }
          let mut source = windows_core::PWSTR::null();
          args.Source(&mut source)?;
          let source = webview2_com::take_pwstr(source);
          let Ok(source) = Url::parse(&source) else { return Ok(()); };
          if source.scheme() != "https" || !is_service_internal_url(service, &source) {
            return Ok(());
          }
          let mut current_source = windows_core::PWSTR::null();
          sender.Source(&mut current_source)?;
          // SPA Р В РЎВР В РЎвЂўР В Р’В¶Р В Р’ВµР РЋРІР‚С™ Р В РЎвЂР В Р’В·Р В РЎВР В Р’ВµР В Р вЂ¦Р В РЎвЂР РЋРІР‚С™Р РЋР Р‰ Р В РЎвЂ”Р РЋРЎвЂњР РЋРІР‚С™Р РЋР Р‰ Р В РЎВР В Р’ВµР В Р’В¶Р В РўвЂР РЋРЎвЂњ postMessage Р В РЎвЂ IPC. Р В РІР‚СњР В РЎвЂўР В РЎвЂќР РЋРЎвЂњР В РЎВР В Р’ВµР В Р вЂ¦Р РЋРІР‚С™ Р РЋРЎвЂњР В Р’В¶Р В Р’Вµ Р РЋР С“Р В Р вЂ Р РЋР РЏР В Р’В·Р В Р’В°Р В Р вЂ¦ Р РЋР С“ NavigationId.
          if !Url::parse(&webview2_com::take_pwstr(current_source)).is_ok_and(|current| current.origin() == source.origin()) {
            return Ok(());
          }
          if let Some(webview) = ready_app.get_webview(get_service_label(service)) {
            let _ = webview.eval("window.__egoistRelayStopReadyProbe?.();");
          }
          complete_service_load(&ready_app, service);
          Ok(())
        })), &mut registration)?;
        {
          // SPA-Р В РЎвЂ”Р В Р’ВµР РЋР вЂљР В Р’ВµР РЋРІР‚В¦Р В РЎвЂўР В РўвЂР РЋРІР‚в„– (Р В Р вЂ¦Р В Р’В°Р В РЎвЂ”Р РЋР вЂљР В РЎвЂР В РЎВР В Р’ВµР РЋР вЂљ, Р В Р вЂ  Reels Р В РЎвЂ Р В РЎвЂўР В Р’В±Р РЋР вЂљР В Р’В°Р РЋРІР‚С™Р В Р вЂ¦Р В РЎвЂў) Р В Р вЂ¦Р В Р’Вµ Р РЋР С“Р В РЎвЂўР В Р’В·Р В РўвЂР В Р’В°Р РЋР вЂ№Р РЋРІР‚С™ Р В Р вЂ¦Р В Р’В°Р В Р вЂ Р В РЎвЂР В РЎвЂ“Р В Р’В°Р РЋРІР‚В Р В РЎвЂР РЋР вЂ№ Р В РўвЂР В РЎвЂўР В РЎвЂќР РЋРЎвЂњР В РЎВР В Р’ВµР В Р вЂ¦Р РЋРІР‚С™Р В Р’В°, Р В Р вЂ¦Р В РЎвЂў Р В РЎВР В Р’ВµР В Р вЂ¦Р РЋР РЏР РЋР вЂ№Р РЋРІР‚С™ Р В Р’В°Р В РўвЂР РЋР вЂљР В Р’ВµР РЋР С“
          let source_app = app.clone();
          core.add_SourceChanged(&SourceChangedEventHandler::create(Box::new(move |sender, _| {
            let Some(sender) = sender else { return Ok(()); };
            let mut source = windows_core::PWSTR::null();
            sender.Source(&mut source)?;
            let source = webview2_com::take_pwstr(source);
            if let Ok(url) = Url::parse(&source) {
              crate::multi_app::instagram_view::apply(&source_app, get_service_label(service), Some(url.path()));
            }
            Ok(())
          })), &mut registration)?;
        }
        let failed_app = app.clone();
        core.add_ProcessFailed(&ProcessFailedEventHandler::create(Box::new(move |sender, args| {
          let Some(args) = args else { return Ok(()); };
          let mut kind = Default::default();
          args.ProcessFailedKind(&mut kind)?;
          log::warn!("[MultiApp] {service} WebView2 process failed: ProcessFailedKind={}", kind.0);
          if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
            // Р В РІР‚ВР РЋР вЂљР В Р’В°Р РЋРЎвЂњР В Р’В·Р В Р’ВµР РЋР вЂљР В Р вЂ¦Р РЋРІР‚в„–Р В РІвЂћвЂ“ Р В РЎвЂ”Р РЋР вЂљР В РЎвЂўР РЋРІР‚В Р В Р’ВµР РЋР С“Р РЋР С“ Р РЋРЎвЂњР В РЎВР В Р’ВµР РЋР вЂљ Р В Р вЂ Р В РЎВР В Р’ВµР РЋР С“Р РЋРІР‚С™Р В Р’Вµ Р РЋР С“ Р В РЎвЂќР В РЎвЂўР В Р вЂ¦Р РЋРІР‚С™Р РЋР вЂљР В РЎвЂўР В Р’В»Р В Р’В»Р В Р’ВµР РЋР вЂљР В РЎвЂўР В РЎВ. Р В РЎС™Р РЋРІР‚в„– Р В Р вЂ¦Р В Р’В° Р В РЎвЂ“Р В Р’В»Р В Р’В°Р В Р вЂ Р В Р вЂ¦Р В РЎвЂўР В РЎВ Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР В РЎвЂќР В Р’Вµ:
            // Р В РЎвЂ”Р В Р’ВµР РЋР вЂљР В Р’ВµР РЋР С“Р В РЎвЂўР В Р’В·Р В РўвЂР В Р’В°Р В Р вЂ¦Р В РЎвЂР В Р’Вµ Р РЋРЎвЂњР РЋРІР‚В¦Р В РЎвЂўР В РўвЂР В РЎвЂР РЋРІР‚С™ Р В Р вЂ  Р В РЎвЂўР РЋРІР‚С™Р В РўвЂР В Р’ВµР В Р’В»Р РЋР Р‰Р В Р вЂ¦Р РЋРІР‚в„–Р В РІвЂћвЂ“ Р В РЎвЂ”Р В РЎвЂўР РЋРІР‚С™Р В РЎвЂўР В РЎвЂќ
            spawn_recovery(&failed_app, service, format!("process failed, kind {}", kind.0));
          } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
            // Р В Р’В Р В Р’ВµР В Р вЂ¦Р В РўвЂР В Р’ВµР РЋР вЂљР В Р’ВµР РЋР вЂљ Р РЋРЎвЂњР В РЎвЂ”Р В Р’В°Р В Р’В», Р В РЎвЂќР В РЎвЂўР В Р вЂ¦Р РЋРІР‚С™Р РЋР вЂљР В РЎвЂўР В Р’В»Р В Р’В»Р В Р’ВµР РЋР вЂљ Р В Р’В¶Р В РЎвЂР В Р вЂ : Р В РўвЂР В РЎвЂўР РЋР С“Р РЋРІР‚С™Р В Р’В°Р РЋРІР‚С™Р В РЎвЂўР РЋРІР‚РЋР В Р вЂ¦Р В РЎвЂў Р В РЎвЂ”Р В Р’ВµР РЋР вЂљР В Р’ВµР В Р’В·Р В Р’В°Р В РЎвЂ“Р РЋР вЂљР РЋРЎвЂњР В Р’В·Р В РЎвЂР РЋРІР‚С™Р РЋР Р‰ Р РЋР С“Р РЋРІР‚С™Р РЋР вЂљР В Р’В°Р В Р вЂ¦Р В РЎвЂР РЋРІР‚В Р РЋРЎвЂњ
            match sender.as_ref().map(|core| core.Reload()) {
              Some(Ok(())) => {}
              _ => spawn_recovery(&failed_app, service, "render process exited, reload failed".to_string()),
            }
          } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE {
            watch_unresponsive_renderer(&failed_app, service);
          }
          Ok(())
        })), &mut registration)?;
      }
      Ok(())
    };
    if let Err(error) = install() {
      emit_service_error(&app, service, format!("Failed to monitor the service browser: {error}"));
    }
  }).map_err(|error| format!("Failed to attach the service load monitor: {error}"))
}

/// Р В Р’В Р В Р’ВµР В Р вЂ¦Р В РўвЂР В Р’ВµР РЋР вЂљР В Р’ВµР РЋР вЂљ Р В Р’В·Р В Р’В°Р В Р вЂ Р В РЎвЂР РЋР С“: Р В Р’В¶Р В РўвЂР РЋРІР‚ВР В РЎВ, Р В Р вЂ¦Р В Р’Вµ Р В РЎвЂўР В Р’В¶Р В РЎвЂР В Р вЂ Р РЋРІР‚ВР РЋРІР‚С™ Р В Р’В»Р В РЎвЂ Р РЋР С“Р В Р’В°Р В РЎВ; Р В Р’ВµР РЋР С“Р В Р’В»Р В РЎвЂ Р РЋР С“Р РЋРІР‚С™Р РЋР вЂљР В Р’В°Р В Р вЂ¦Р В РЎвЂР РЋРІР‚В Р В Р’В° Р В Р вЂ¦Р В Р’Вµ Р В РЎвЂўР РЋРІР‚С™Р В Р вЂ Р В Р’ВµР РЋРІР‚РЋР В Р’В°Р В Р’ВµР РЋРІР‚С™ Р В Р вЂ¦Р В Р’В° Р РЋР С“Р В РЎвЂќР РЋР вЂљР В РЎвЂР В РЎвЂ”Р РЋРІР‚С™, Р В РЎвЂ”Р В Р’ВµР РЋР вЂљР В Р’ВµР В Р’В·Р В Р’В°Р В РЎвЂ“Р РЋР вЂљР РЋРЎвЂњР В Р’В¶Р В Р’В°Р В Р’ВµР В РЎВ Р В Р’ВµР РЋРІР‚В.
/// Р В РІР‚С”Р В РЎвЂР В РЎВР В РЎвЂР РЋРІР‚С™ Р В РЎвЂ”Р В Р’ВµР РЋР вЂљР В Р’ВµР РЋР С“Р В РЎвЂўР В Р’В·Р В РўвЂР В Р’В°Р В Р вЂ¦Р В РЎвЂР В РІвЂћвЂ“ Р В Р вЂ¦Р В Р’Вµ Р РЋРІР‚С™Р РЋР вЂљР В Р’В°Р РЋРІР‚С™Р В РЎвЂР РЋРІР‚С™Р РЋР С“Р РЋР РЏ, WebView Р В Р вЂ¦Р В Р’Вµ Р В Р’В·Р В Р’В°Р В РЎвЂќР РЋР вЂљР РЋРІР‚в„–Р В Р вЂ Р В Р’В°Р В Р’ВµР РЋРІР‚С™Р РЋР С“Р РЋР РЏ.
#[cfg(windows)]
fn watch_unresponsive_renderer(app: &AppHandle, service: &'static str) {
  static X_WATCHING: AtomicBool = AtomicBool::new(false);
  static INSTAGRAM_WATCHING: AtomicBool = AtomicBool::new(false);
  let watching = if service == X_APP { &X_WATCHING } else { &INSTAGRAM_WATCHING };
  if watching.swap(true, Ordering::AcqRel) {
    return;
  }
  let app = app.clone();
  std::thread::spawn(move || {
    std::thread::sleep(UNRESPONSIVE_GRACE);
    if let Some(webview) = app.get_webview(get_service_label(service)) {
      if renderer_answers(&webview) {
        log::info!("[MultiApp] {service} renderer recovered by itself");
      } else {
        log::warn!("[MultiApp] {service} renderer is still unresponsive, reloading");
        let app_for_main = app.clone();
        let _ = run_on_main(&app, move || {
          if let Some(webview) = app_for_main.get_webview(get_service_label(service))
            && let Err(error) = webview.reload()
          {
            log::warn!("[MultiApp] {service} reload after hang failed: {error}");
          }
        });
      }
    }
    watching.store(false, Ordering::Release);
  });
}

#[cfg(not(windows))]
fn watch_unresponsive_renderer(_: &AppHandle, _: &'static str) {}

const UNRESPONSIVE_GRACE: Duration = Duration::from_secs(5);

/// Р В РІР‚в„ўР РЋРІР‚в„–Р В РЎвЂ”Р В РЎвЂўР В Р’В»Р В Р вЂ¦Р РЋР РЏР В Р’ВµР РЋРІР‚С™ Р РЋРІР‚С™Р РЋР вЂљР В РЎвЂР В Р вЂ Р В РЎвЂР В Р’В°Р В Р’В»Р РЋР Р‰Р В Р вЂ¦Р РЋРІР‚в„–Р В РІвЂћвЂ“ Р РЋР С“Р В РЎвЂќР РЋР вЂљР В РЎвЂР В РЎвЂ”Р РЋРІР‚С™ Р В Р вЂ  Р РЋР С“Р РЋРІР‚С™Р РЋР вЂљР В Р’В°Р В Р вЂ¦Р В РЎвЂР РЋРІР‚В Р В Р’Вµ Р В РЎвЂ Р В Р’В¶Р В РўвЂР РЋРІР‚ВР РЋРІР‚С™ Р В РЎвЂўР РЋРІР‚С™Р В Р вЂ Р В Р’ВµР РЋРІР‚С™Р В Р’В°: Р В Р’В·Р В Р’В°Р В Р вЂ Р В РЎвЂР РЋР С“Р РЋРІвЂљВ¬Р В РЎвЂР В РІвЂћвЂ“ Р РЋР вЂљР В Р’ВµР В Р вЂ¦Р В РўвЂР В Р’ВµР РЋР вЂљР В Р’ВµР РЋР вЂљ Р В Р’ВµР В РЎвЂ“Р В РЎвЂў Р В Р вЂ¦Р В Р’Вµ Р В Р вЂ Р В Р’ВµР РЋР вЂљР В Р вЂ¦Р РЋРІР‚ВР РЋРІР‚С™.
#[cfg(windows)]
fn renderer_answers(webview: &tauri::Webview) -> bool {
  let (sender, receiver) = std::sync::mpsc::channel();
  let started = webview.with_webview(move |platform| {
    let run = || -> windows_core::Result<()> {
      unsafe {
        let core = platform.controller().CoreWebView2()?;
        let handler = webview2_com::ExecuteScriptCompletedHandler::create(Box::new(move |_, _| {
          let _ = sender.send(());
          Ok(())
        }));
        core.ExecuteScript(&windows_core::HSTRING::from("1"), &handler)
      }
    };
    let _ = run();
  });
  started.is_ok() && receiver.recv_timeout(Duration::from_secs(2)).is_ok()
}

fn is_browser_error_document(webview: &tauri::Webview) -> bool {
  webview
    .url()
    .is_ok_and(|url| url.scheme() == "chrome-error" && url.host_str() == Some("chromewebdata"))
}

fn create_service_auth_window(
  app_handle: &AppHandle,
  service: &'static str,
  url: Url,
  features: NewWindowFeatures,
) -> NewWindowResponse<tauri::Wry> {
  if !crate::platform::workspace_privacy::allows_native_content()
    || !allow_service_navigation(app_handle, service, &url)
  {
    return NewWindowResponse::Deny;
  }

  let label_prefix = if service == X_APP {
    X_AUTH_WINDOW_LABEL_PREFIX
  } else {
    "instagram-auth"
  };
  let label = format!(
    "{label_prefix}-{}",
    X_AUTH_WINDOW_SEQUENCE.fetch_add(1, Ordering::Relaxed)
  );
  let popup_navigation_app = app_handle.clone();
  let popup_label = label.clone();
  let nested_popup_app = app_handle.clone();
  let data_dir = match get_service_data_directory(app_handle, service) {
    Ok(path) => path,
    Err(error) => {
      log::error!("Failed to locate the {service} sign-in profile: {error}");
      return NewWindowResponse::Deny;
    }
  };
  if let Err(error) = std::fs::create_dir_all(&data_dir) {
    log::error!("Failed to create the {service} sign-in profile: {error}");
    return NewWindowResponse::Deny;
  }
  let builder = WebviewWindowBuilder::new(
    app_handle,
    label,
    WebviewUrl::External(Url::parse("about:blank").expect("about:blank must be a valid URL")),
  )
  .data_directory(data_dir)
  .disable_drag_drop_handler()
  .on_download(move |webview, event| handle_download(&webview, service, event));

  #[cfg(windows)]
  let builder = builder.additional_browser_args(&service_browser_arguments(service));

  let builder = builder
    .title(if service == X_APP {
      X_AUTH_WINDOW_TITLE
    } else {
      "Instagram Р Р†Р вЂљРІР‚Сњ Р В РІР‚в„ўР РЋРІР‚В¦Р В РЎвЂўР В РўвЂ"
    })
    .inner_size(X_AUTH_WINDOW_WIDTH, X_AUTH_WINDOW_HEIGHT)
    .min_inner_size(X_AUTH_WINDOW_MIN_WIDTH, X_AUTH_WINDOW_MIN_HEIGHT)
    .resizable(true)
    .theme(Some(crate::platform::native_theme::window_theme()))
    .background_color(crate::platform::native_theme::background_color())
    .visible(!crate::should_avoid_foreground())
    .focused(!crate::should_avoid_foreground())
    .window_features(features)
    .on_new_window(move |nested_url, nested_features| {
      create_service_auth_window(&nested_popup_app, service, nested_url, nested_features)
    })
    .on_navigation(move |popup_url| {
      let allowed = allow_service_navigation(&popup_navigation_app, service, popup_url);
      if !allowed && is_google_sign_in(popup_url) {
        if let Some(popup) = popup_navigation_app.get_window(&popup_label) {
          let _ = popup.close();
        }
      }
      allowed
    });

  let main_window = match app_handle.get_window("main") {
    Some(main_window) => main_window,
    None => {
      emit_service_error(
        app_handle,
        service,
        "Main window not found while opening sign-in".to_string(),
      );
      return NewWindowResponse::Deny;
    }
  };

  #[cfg(windows)]
  let builder = match main_window.hwnd() {
    Ok(owner) => builder.owner_raw(owner),
    Err(error) => {
      emit_service_error(
        app_handle,
        service,
        format!("Failed to attach the sign-in window: {error}"),
      );
      return NewWindowResponse::Deny;
    }
  };

  #[cfg(target_os = "macos")]
  let builder = match main_window.ns_window() {
    Ok(parent) => builder.parent_raw(parent),
    Err(error) => {
      emit_service_error(
        app_handle,
        service,
        format!("Failed to attach the sign-in window: {error}"),
      );
      return NewWindowResponse::Deny;
    }
  };

  #[cfg(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd"
  ))]
  let builder = match main_window.gtk_window() {
    Ok(parent) => builder.transient_for_raw(&parent),
    Err(error) => {
      emit_service_error(
        app_handle,
        service,
        format!("Failed to attach the sign-in window: {error}"),
      );
      return NewWindowResponse::Deny;
    }
  };

  match builder.build() {
    Ok(window) => {
      cancel_notification_retry(service);
      if let Err(error) = downloads::install(window.as_ref(), service) {
        log::warn!("[Media] Sign-in WebView download hooks unavailable: {error}");
      }
      NewWindowResponse::Create { window }
    },
    Err(error) => {
      emit_service_error(
        app_handle,
        service,
        format!("Failed to open the sign-in window: {error}"),
      );
      NewWindowResponse::Deny
    }
  }
}

fn apply_webview_bounds(
  app_handle: &AppHandle,
  label: &str,
  bounds: AppBounds,
) -> Result<(), String> {
  let webview = app_handle
    .get_webview(label)
    .ok_or_else(|| format!("{label} webview is not available"))?;
  let (width, height) = (bounds.width, bounds.height);
  let bounds = Rect {
    position: Position::Logical(LogicalPosition::new(bounds.x as f64, bounds.y as f64)),
    size: Size::Logical(LogicalSize::new(bounds.width as f64, bounds.height as f64)),
  };

  webview
    .set_bounds(bounds)
    .map_err(|error| format!("Failed to resize {label}: {error}"))?;
  crate::multi_app::instagram_view::remember_bounds(app_handle, label, width, height);
  Ok(())
}

fn resolve_x_bounds(
  main_window: &tauri::Window,
  requested: AppBounds,
) -> Result<AppBounds, String> {
  if requested.x < 0 || requested.y < 0 {
    return Err("X bounds position must be non-negative".to_string());
  }
  if requested.width <= 0 || requested.height <= 0 {
    return Err("X bounds size must be positive".to_string());
  }

  let physical_size = main_window
    .inner_size()
    .map_err(|error| format!("Failed to read main window size: {error}"))?;
  let scale_factor = main_window
    .scale_factor()
    .map_err(|error| format!("Failed to read main window scale: {error}"))?;
  if !scale_factor.is_finite() || scale_factor <= 0.0 {
    return Err("Main window scale is invalid".to_string());
  }

  let window_width = (physical_size.width as f64 / scale_factor).floor() as i32;
  let window_height = (physical_size.height as f64 / scale_factor).floor() as i32;
  if requested.x >= window_width || requested.y >= window_height {
    return Err("X bounds start outside the main window".to_string());
  }

  Ok(AppBounds {
    x: requested.x,
    y: requested.y,
    width: requested.width.min(window_width - requested.x),
    height: requested.height.min(window_height - requested.y),
  })
}

pub(crate) fn handle_download(webview: &tauri::Webview, service: &str, event: DownloadEvent<'_>) -> bool {
  match event {
    DownloadEvent::Requested { url, destination } => {
      if let Err(error) = downloads::request(webview, service, &url, destination) {
        log::warn!("[Media] Native download request rejected: {error}");
        return false;
      }
      if is_smoke_test() && url.as_str() == SMOKE_CANCEL_DOWNLOAD_URL {
        if let Some(mut payload) = downloads::finish(webview, service, &url, Some(destination), false) {
          payload["smokeCanceled"] = serde_json::json!(true);
          let _ = webview.app_handle().emit_to("main", "download-finished", payload);
        }
        return false;
      }
    }
    DownloadEvent::Finished { url, path, success } => {
      if let Some(payload) = downloads::finish(webview, service, &url, path.as_deref(), success) {
        if let Err(error) = webview.app_handle().emit_to("main", "download-finished", payload) {
          log::error!("Failed to report the {service} download result: {error}");
        }
      }
    }
    _ => {}
  }
  true
}

fn allow_service_navigation(app_handle: &AppHandle, service: &'static str, url: &Url) -> bool {
  if is_google_sign_in(url) {
    show_direct_login_help(app_handle, service);
    return false;
  }
  if is_service_internal_url(service, url) {
    return true;
  }
  if crate::platform::workspace_privacy::allows_native_content() { open_external_navigation(app_handle, url); }
  false
}

fn show_direct_login_help(app_handle: &AppHandle, service: &'static str) {
  cancel_service_load_deadline(service);
  get_service_waiting_flag(service).store(true, Ordering::Release);
  if let Some(webview) = app_handle.get_webview(get_service_label(service)) {
    set_media_active(&webview, false);
    if let Err(error) = webview.hide() {
      emit_service_error(app_handle, service, format!("Failed to show sign-in help: {error}"));
      return;
    }
  }
  if get_active_app() == service && crate::platform::workspace_privacy::allows_native_content()
    && !has_social_overlay() && !crate::should_avoid_foreground()
  {
    if let Some(main) = app_handle.get_webview("main") {
      let _ = main.set_focus();
    }
  }
  emit_service_status(app_handle, service, "auth-required");
}

fn log_service_error(service: &str, message: &str) {
  match service_load_timer(service).finish(Instant::now()) {
    Some(elapsed) => log::warn!("[MultiApp] {service} error after {} ms: {message}", elapsed.as_millis()),
    None => log::warn!("[MultiApp] {service} error: {message}"),
  }
}

fn get_x_bounds() -> Option<AppBounds> {
  *CURRENT_X_BOUNDS
    .lock()
    .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn store_x_bounds(bounds: AppBounds) {
  *CURRENT_X_BOUNDS
    .lock()
    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(bounds);
}

fn service_display_name(service: &str) -> &'static str {
  if service == X_APP { "X" } else { "Instagram" }
}

fn get_service_load_state(service: &str) -> &'static str {
  let state = if service == X_APP { &X_LOAD_STATE } else { &INSTAGRAM_LOAD_STATE };
  *state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn emit_service_status(app_handle: &AppHandle, service: &str, state: &'static str) {
  emit_service_status_with(app_handle, service, state, None);
}

fn emit_service_status_with(
  app_handle: &AppHandle,
  service: &str,
  state: &'static str,
  message: Option<String>,
) {
  let (slot, event_name) = if service == X_APP {
    (&X_LOAD_STATE, X_STATUS_EVENT)
  } else {
    (&INSTAGRAM_LOAD_STATE, INSTAGRAM_STATUS_EVENT)
  };
  let previous_state = {
    let mut load_state = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    std::mem::replace(&mut *load_state, state)
  };
  if previous_state != state && matches!(state, "loading" | "ready" | "error" | "auth-required") {
    log::info!("[MultiApp] UI state: {service} {state}");
    if state == "ready" {
      notify_service_ready(service);
    }
  }
  let payload = ServiceStatusPayload { state, url: None, message };
  if let Err(error) = app_handle.emit_to("main", event_name, payload) {
    log::warn!("[MultiApp] Failed to emit {} status: {error}", service_display_name(service));
  }
}

fn emit_service_error(app_handle: &AppHandle, service: &str, message: String) {
  log_service_error(service, &message);
  cancel_service_load_deadline(service);
  get_service_waiting_flag(service).store(true, Ordering::Release);
  let label = get_service_label(service);
  if let Some(webview) = app_handle.get_webview(label) {
    set_media_active(&webview, false);
    if let Err(error) = webview.hide() {
      log::warn!("[MultiApp] Failed to hide {} after an error: {error}", service_display_name(service));
    }
  }
  emit_service_status_with(app_handle, service, "error", Some(message));
}

#[tauri::command]
pub async fn multi_x_navigate(app_handle: AppHandle, action: String) -> Result<(), String> {
  navigate_social(app_handle, X_APP, action)
}

#[tauri::command]
pub async fn multi_instagram_navigate(app_handle: AppHandle, action: String) -> Result<(), String> {
  navigate_social(app_handle, INSTAGRAM_APP, action)
}

fn navigate_social(
  app_handle: AppHandle,
  service: &'static str,
  action: String,
) -> Result<(), String> {
  let name = service_display_name(service);
  if has_social_overlay() { return Err("SHARE_BUSY".to_string()); }
  if !crate::platform::workspace_privacy::allows_native_content() { return Err("MEDIA_OPERATIONS_OPEN".into()); }
  if action == "browser-login" {
    return open_service_login_in_browser(app_handle, service);
  }
  let result: Result<(), String> = (|| {
    if get_active_app() != service {
      return Err(format!("{name} is not active"));
    }
    let label = get_service_label(service);
    let webview = app_handle
      .get_webview(label)
      .ok_or_else(|| format!("{name} webview is not available"))?;

    sleep::wake(&app_handle, service);
    if action == "reload" || action == "home" || action == "login" {
      service_auto_retry(service).reset();
      begin_service_load(&app_handle, service);
    }

    if get_service_waiting_flag(service).load(Ordering::Acquire) {
      emit_service_status(&app_handle, service, "loading");
    } else {
      show_checked(&app_handle, label)
        .map_err(|error| format!("Failed to show {name}: {error}"))?;
      if can_present_social(&app_handle) && !crate::should_avoid_foreground() {
        webview.set_focus().map_err(|error| format!("Failed to focus {name}: {error}"))?;
      }
    }

    let home_url = if service == X_APP { parse_x_home_url()? } else { parse_instagram_home_url()? };
    match action.as_str() {
      "back" => webview.eval("window.history.back()"),
      "forward" => webview.eval("window.history.forward()"),
      "reload" => webview.reload(),
      "home" => webview.navigate(home_url),
      "login" => webview.navigate(service_login_url(service)),
      _ => return Err(format!("Unknown {name} navigation action: {action}")),
    }
    .map_err(|error| format!("Failed to navigate {name}: {error}"))?;
    recovery::retry_on_timeout(|| probe_webview(&webview)).map_err(|error| {
      if error.is_dead() {
        spawn_recovery(&app_handle, service, format!("navigate failed: {error}"));
      }
      format!("Failed to navigate {name}: {error}")
    })
  })();

  if let Err(message) = &result {
    emit_service_error(&app_handle, service, message.clone());
  }
  result
}

fn activate_social(
  app_handle: &AppHandle,
  service: &'static str,
  requested_bounds: Option<AppBounds>,
) -> Result<(), String> {
  let name = service_display_name(service);
  let label = get_service_label(service);
  let (other_service, other_label) = if service == X_APP {
    (INSTAGRAM_APP, INSTAGRAM_WEBVIEW_LABEL)
  } else {
    (X_APP, X_WEBVIEW_LABEL)
  };
  let main_window = app_handle
    .get_window("main")
    .ok_or_else(|| "Main window not found".to_string())?;
  if let Err(error) = main_window.set_theme(Some(crate::platform::native_theme::window_theme())) {
    log::warn!("[MultiApp] Failed to set the native window theme: {error}");
  }
  let requested_bounds = requested_bounds
    .or_else(get_x_bounds)
    .unwrap_or_else(|| default_x_bounds(&main_window));
  let bounds = resolve_x_bounds(&main_window, requested_bounds)?;
  let was_active = get_active_app() == service;

  sleep::wake(app_handle, service);
  if let Some(other_webview) = app_handle.get_webview(other_label) {
    set_media_active(&other_webview, false);
    let _ = hide_checked(app_handle, other_label);
    sleep::schedule(app_handle, other_service);
  }

  if let Some(webview) = app_handle.get_webview(label) {
    let mut broken = apply_webview_bounds(app_handle, label, bounds)
      .err()
      .map(|error| format!("bounds: {error}"));
    let load_state = get_service_load_state(service);
    if broken.is_some() {
      // dead controller detected on bounds
    } else if load_state == "error" || is_browser_error_document(&webview) {
      service_auto_retry(service).reset();
      begin_service_load(app_handle, service);
      webview.reload().map_err(|error| format!("Failed to reload {name}: {error}"))?;
    } else if load_state == "auth-required" {
      emit_service_status(app_handle, service, "auth-required");
    } else if get_service_waiting_flag(service).load(Ordering::Acquire) {
      emit_service_status(app_handle, service, "loading");
    } else {
      match show_checked(app_handle, label) {
        Err(error) if !error.is_dead() => {
          return Err(format!("Failed to show {name}: {error}"));
        }
        Err(error) => broken = Some(format!("show: {error}")),
        Ok(()) => {
          if can_present_social(app_handle)
            && !crate::should_avoid_foreground()
            && let Err(error) = webview.set_focus()
          {
            if !was_active {
              let _ = hide_checked(app_handle, label);
            }
            return Err(format!("Failed to focus {name}: {error}"));
          }
          emit_service_status(app_handle, service, get_service_load_state(service));
        }
      }
    }
    if let Some(reason) = broken {
      recreate_service_webview(app_handle, service, &reason)?;
    }
  } else {
    create_social_webview(app_handle, service, &main_window, bounds, false)?;
  }

  store_x_bounds(bounds);
  set_active_app(service);
  if let Some(webview) = app_handle.get_webview(label) {
    let visible = can_present_social(app_handle)
      && !get_service_waiting_flag(service).load(Ordering::Acquire)
      && get_service_load_state(service) != "auth-required";
    set_media_active(&webview, visible);
    if !visible {
      let _ = webview.hide();
    }
  }
  Ok(())
}

fn create_social_webview(
  app_handle: &AppHandle,
  service: &'static str,
  main_window: &tauri::Window,
  bounds: AppBounds,
  start_hidden: bool,
) -> Result<(), String> {
  let name = service_display_name(service);
  let label = get_service_label(service);
  let navigation_app = app_handle.clone();
  let new_window_app = app_handle.clone();
  let data_dir = get_service_data_directory(app_handle, service)?;
  std::fs::create_dir_all(&data_dir)
    .map_err(|error| format!("Failed to create the {name} profile: {error}"))?;
  let share_token = uuid::Uuid::new_v4().to_string();
  #[cfg(windows)]
  let ready_token = uuid::Uuid::new_v4().to_string();
  service_auto_retry(service).reset();
  begin_service_load(app_handle, service);

  let enhancer = if service == X_APP {
    crate::media::social_share::create_enhancer_script(X_ENHANCER_SCRIPT, &share_token, X_APP)
  } else {
    INSTAGRAM_ENHANCER_SCRIPT.to_string()
  };
  let webview_builder = WebviewBuilder::new(
    label,
    WebviewUrl::External(parse_initial_service_url(service)?),
  )
  .focused(false)
  .data_directory(data_dir)
  .background_color(crate::platform::native_theme::background_color())
  .disable_drag_drop_handler()
  .on_download(move |webview, event| handle_download(&webview, service, event))
  .initialization_script(&enhancer);

  let webview_builder = apply_service_network_profile(webview_builder, service);
  #[cfg(windows)]
  let notification_service = if service == X_APP { crate::notifications::Service::X } else { crate::notifications::Service::Instagram };
  #[cfg(windows)]
  let webview_builder = webview_builder
    .initialization_script(&create_service_ready_script(&ready_token))
    .initialization_script(crate::notifications::social_enrichment_script(notification_service));

  let webview_builder = webview_builder
    .on_new_window(move |url, features| {
      create_service_auth_window(&new_window_app, service, url, features)
    })
    .on_navigation(move |url| {
      if service == X_APP
        && crate::media::social_share::intercept_navigation(&navigation_app, X_APP, &share_token, url)
      {
        return false;
      }
      allow_service_navigation(&navigation_app, service, url)
    });
  #[cfg(not(windows))]
  let webview_builder = webview_builder.on_page_load(move |webview, payload| {
    if get_service_load_state(service) == "auth-required" {
      return;
    }
    match payload.event() {
      PageLoadEvent::Started => begin_service_load(webview.app_handle(), service),
      PageLoadEvent::Finished => {
        if is_browser_error_document(&webview) {
          emit_service_error(
            webview.app_handle(),
            service,
            format!("{name} page could not load"),
          );
          return;
        }
        complete_service_load(webview.app_handle(), service);
      }
    }
  });

  let position = LogicalPosition::new(-1.0, -1.0);
  let size = LogicalSize::new(1.0, 1.0);
  log::info!("[MultiApp] Creating {name} webview with bounds: {:?}", bounds);
  let webview = main_window
    .add_child(webview_builder, position, size)
    .map_err(|err| format!("Failed to create {name} webview: {err}"))?;
  log::info!("[MultiApp] Created {name} webview");

  crate::multi_app::instagram_view::reset(label);
  crate::multi_app::relay_cache::clear_pending_for_service(&webview);
  webview.hide().map_err(|error| error.to_string())?;
  apply_webview_bounds(app_handle, label, bounds)?;

  #[cfg(windows)]
  {
    downloads::install(&webview, service)?;
    if let Err(error) = crate::notifications::install(&webview, notification_service) {
      log::debug!("[MultiApp] {name} notification listener unavailable: {error}");
    }
    install_service_load_observers(&webview, service, ready_token)?;
    let home = if service == X_APP { parse_x_home_url()? } else { parse_instagram_home_url()? };
    webview.navigate(home).map_err(|error| format!("Failed to start loading {name}: {error}"))?;
  }

  if start_hidden
    || get_service_waiting_flag(service).load(Ordering::Acquire)
    || !crate::platform::workspace_privacy::allows_native_content()
  {
    let _ = webview.hide();
  } else {
    show_checked(app_handle, label).map_err(|error| {
      let _ = webview.hide();
      format!("Failed to show {name}: {error}")
    })?;
    if can_present_social(app_handle) && !crate::should_avoid_foreground() {
      webview.set_focus().map_err(|error| {
        let _ = webview.hide();
        format!("Failed to focus {name}: {error}")
      })?;
    }
  }
  Ok(())
}
