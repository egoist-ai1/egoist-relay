use serde::{Deserialize, Serialize};
use std::{
  cell::RefCell,
  collections::VecDeque,
  hash::{DefaultHasher, Hash, Hasher},
  path::PathBuf,
  slice,
  sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
  time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, Webview};
use url::Url;
use uuid::Uuid;
use webview2_com::{
  CoTaskMemPWSTR,
  Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS,
    COREWEBVIEW2_PERMISSION_STATE_ALLOW, COREWEBVIEW2_PERMISSION_STATE_DENY,
    ICoreWebView2, ICoreWebView2_13, ICoreWebView2_24, ICoreWebView2Notification, ICoreWebView2Profile4,
    ICoreWebView2PermissionRequestedEventArgs3,
  },
  NotificationReceivedEventHandler, PermissionRequestedEventHandler,
  SetPermissionStateCompletedHandler, ExecuteScriptCompletedHandler,
};
use windows_core::{HSTRING, Interface, PCWSTR, PWSTR};

mod queue;
use queue::{Offer, PendingNotices};

mod avatar;

#[path = "native_system.rs"]
mod system;
mod social_activity;
mod social_enrich;

pub(crate) fn social_enrichment_script(service: Service) -> String {
  let enabled = is_service_enabled(service);
  let x_following_only = is_x_following_only();
  format!(
    "window.__egoistSocialInitialConfig = {{ enabled: {enabled}, xFollowingOnly: {x_following_only} }};\n{}",
    social_enrich::SCRIPT
  )
}

const MAX_TITLE: usize = 256;
const MAX_BODY: usize = 2048;
const MAX_ICON: usize = 128 * 1024;
const MAX_SHOWN: usize = 64;
const AVATAR_WAIT: Duration = Duration::from_millis(600);
const X_NOTICES: u8 = 1;
const INSTAGRAM_NOTICES: u8 = 2;
static SOCIAL_NOTICES: AtomicU8 = AtomicU8::new(0);
static X_FOLLOWING_ONLY: AtomicBool = AtomicBool::new(true);
static TELEGRAM_NOTICES: AtomicBool = AtomicBool::new(true);
static SOUND_VOLUME: AtomicU8 = AtomicU8::new(5);
static LOCK_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Service {
  Telegram,
  X,
  Instagram,
}

impl Service {
  fn name(self) -> &'static str {
    match self {
      Self::Telegram => "Telegram",
      Self::X => "X",
      Self::Instagram => "Instagram",
    }
  }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TelegramTarget {
  chat_id: Option<String>,
  message_id: Option<i32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TelegramNotice {
  title: String,
  body: String,
  icon: Option<String>,
  volume: u8,
  is_silent: bool,
  target: TelegramTarget,
}

enum Target {
  Telegram(TelegramTarget),
  Web(ICoreWebView2Notification),
  SocialActivity(u64),
  SocialRich {
    external_key: u64,
    url: Option<Url>,
  },
}

struct Content {
  service: Service,
  title: String,
  body: String,
  icon: Option<String>,
  volume: f64,
  id: Uuid,
  redacted: bool,
}

struct Notice {
  content: Content,
  target: Target,
  avatar_url: Option<Url>,
  replaces: Option<Uuid>,
}

impl Notice {
  fn duplicate_key(&self) -> Option<u64> {
    if let Target::SocialRich { external_key, .. } = &self.target {
      return Some(*external_key);
    }
    let Target::Telegram(target) = &self.target else { return None; };
    let mut hasher = DefaultHasher::new();
    (
      target.chat_id.as_deref()?,
      target.message_id?,
      &self.content.title,
      &self.content.body,
      self.content.volume.to_bits(),
    ).hash(&mut hasher);
    Some(hasher.finish())
  }

  fn hide_preview(&mut self) {
    (self.content.title, self.content.body, self.content.icon) =
      private_preview(self.content.service);
    self.avatar_url = None;
    self.content.redacted = true;
    match &mut self.target {
      Target::Telegram(target) => *target = TelegramTarget::default(),
      Target::SocialRich { url, .. } => *url = None,
      Target::Web(_) | Target::SocialActivity(_) => {}
    }
  }
}

struct Delivered {
  id: Uuid,
  service: Service,
  target: Target,
  redacted: bool,
  since: Instant,
  notification: system::SystemToast,
}

struct Center {
  pending: PendingNotices<Notice>,
  preparing: Option<Notice>,
  delivered: VecDeque<Delivered>,
}

thread_local! {
  static CENTER: RefCell<Center> = const { RefCell::new(Center {
    pending: PendingNotices::new(),
    preparing: None,
    delivered: VecDeque::new(),
  }) };
}

fn can_notify(app: &AppHandle) -> bool {
  !crate::is_research_headless()
    && (!crate::is_background_control() || notification_smoke_enabled())
    && app.get_window("main").is_some()
}

pub(crate) fn notification_smoke_enabled() -> bool {
  notice_smoke_profile().is_some()
}

fn notice_smoke_profile() -> Option<PathBuf> {
  if std::env::var("EGOIST_RELAY_SMOKE_TEST").as_deref() != Ok("1")
    || std::env::var("EGOIST_RELAY_SMOKE_NOTIFICATIONS").as_deref() != Ok("1")
    || std::env::var("EGOIST_RELAY_CONTROL_MODE").as_deref() == Ok("background")
  {
    return None;
  }
  std::env::var_os("EGOIST_RELAY_TEST_PROFILE")
    .map(PathBuf::from)
    .filter(|path| path.is_absolute() && path.is_dir())
}

pub(crate) fn set_notice_settings(
  app: &AppHandle,
  telegram_enabled: Option<bool>,
  x_enabled: bool,
  x_following_only: bool,
  instagram_enabled: bool,
  volume: u8,
) {
  if let Some(enabled) = telegram_enabled {
    TELEGRAM_NOTICES.store(enabled, Ordering::Release);
  }
  SOUND_VOLUME.store(volume.min(10), Ordering::Relaxed);
  let x_following_changed = X_FOLLOWING_ONLY.swap(x_following_only, Ordering::AcqRel) != x_following_only;
  let enabled = (u8::from(x_enabled) * X_NOTICES) | (u8::from(instagram_enabled) * INSTAGRAM_NOTICES);
  let changed = SOCIAL_NOTICES.swap(enabled, Ordering::AcqRel) ^ enabled;
  let removed = CENTER.with_borrow_mut(|center| {
    center
      .pending
      .remove_where(|notice| !is_service_enabled(notice.content.service))
  });
  removed.into_iter().for_each(close_notice);
  for (mask, service, label, filter_changed) in [
    (X_NOTICES, Service::X, "x_webview", x_following_changed),
    (INSTAGRAM_NOTICES, Service::Instagram, "instagram_webview", false),
  ] {
    let enabled_changed = changed & mask != 0;
    if !enabled_changed && !filter_changed {
      continue;
    }
    social_activity::reset(service);
    if let Some(view) = app.get_webview(label) {
      let _ = view.with_webview(move |platform| {
        match unsafe { platform.controller().CoreWebView2() } {
          Ok(core) => {
            if enabled_changed
              && let Err(error) = apply_profile_permission(&core, service, is_service_enabled(service))
            {
              log::debug!("[LagomAlerts] Could not set service notification permission: {error}");
            }
            apply_enrich_config(&core, service, true);
          }
          Err(error) => {
            log::debug!("[LagomAlerts] Could not access webview for notification settings: {error}");
          }
        }
      });
    }
  }
}

pub(super) fn is_x_following_only() -> bool {
  X_FOLLOWING_ONLY.load(Ordering::Acquire)
}

pub(super) fn apply_enrich_config(core: &ICoreWebView2, service: Service, reset_cutoff: bool) {
  let enabled = is_service_enabled(service);
  let x_following_only = is_x_following_only();
  let script = format!(
    "window.__egoistSocialConfigure && window.__egoistSocialConfigure({{ enabled: {enabled}, xFollowingOnly: {x_following_only}, resetCutoff: {reset_cutoff} }});"
  );
  let script = HSTRING::from(script);
  let handler = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
  let _ = unsafe { core.ExecuteScript(PCWSTR(script.as_ptr()), &handler) };
}

fn is_service_enabled(service: Service) -> bool {
  let enabled = SOCIAL_NOTICES.load(Ordering::Acquire);
  match service {
    Service::Telegram => TELEGRAM_NOTICES.load(Ordering::Acquire),
    Service::X => enabled & X_NOTICES != 0,
    Service::Instagram => enabled & INSTAGRAM_NOTICES != 0,
  }
}

fn service_origins(service: Service) -> &'static [&'static str] {
  match service {
    Service::Telegram => &[],
    Service::X => &["https://x.com", "https://www.x.com", "https://twitter.com", "https://www.twitter.com"],
    Service::Instagram => &["https://instagram.com", "https://www.instagram.com"],
  }
}

fn trusted_origin(service: Service, raw: &str) -> bool {
  let Ok(url) = Url::parse(raw) else {
    return false;
  };
  if url.scheme() != "https"
    || url.port().is_some()
    || !url.username().is_empty()
    || url.password().is_some()
  {
    return false;
  }
  service_origins(service).contains(&url.origin().ascii_serialization().as_str())
}

fn apply_profile_permission(core: &ICoreWebView2, service: Service, enabled: bool) -> windows_core::Result<()> {
  let profile = unsafe { core.cast::<ICoreWebView2_13>()?.Profile()? }.cast::<ICoreWebView2Profile4>()?;
  let state = if enabled { COREWEBVIEW2_PERMISSION_STATE_ALLOW } else { COREWEBVIEW2_PERMISSION_STATE_DENY };
  for origin in service_origins(service) {
    let origin = HSTRING::from(*origin);
    let handler = SetPermissionStateCompletedHandler::create(Box::new(move |result| {
      if let Err(error) = result {
        log::debug!("[LagomAlerts] Service notification permission was not saved: {error}");
      }
      Ok(())
    }));
    unsafe {
      profile.SetPermissionState(COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS, PCWSTR(origin.as_ptr()), state, &handler)?;
    }
  }
  Ok(())
}

fn valid_icon(icon: &str) -> bool {
  let Some((media_type, payload)) = icon.split_once(',') else {
    return false;
  };
  if icon.len() > MAX_ICON
    || !matches!(
      media_type,
      "data:image/png;base64"
        | "data:image/jpeg;base64"
        | "data:image/gif;base64"
        | "data:image/webp;base64"
    )
  {
    return false;
  }
  let data = payload.trim_end_matches('=');
  !data.is_empty()
    && payload.len() % 4 == 0
    && payload.len() - data.len() <= 2
    && data
      .bytes()
      .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))
}

unsafe fn read_web_string(
  read: impl FnOnce(*mut PWSTR) -> windows_core::Result<()>,
  limit: usize,
) -> windows_core::Result<String> {
  let mut value = PWSTR::null();
  let result = read(&mut value);
  let _allocation = CoTaskMemPWSTR::from(value);
  result?;
  if value.is_null() {
    return Ok(String::new());
  }
  let start = value.as_ptr();
  for length in 0..=limit {
    if unsafe { *start.add(length) } == 0 {
      return Ok(String::from_utf16_lossy(unsafe {
        slice::from_raw_parts(start, length)
      }));
    }
  }
  Ok(String::new())
}

pub(crate) fn install(view: &Webview, service: Service) -> tauri::Result<()> {
  let app = view.app_handle().clone();
  view.with_webview(move |platform| {
    let install = || unsafe {
      let core = platform.controller().CoreWebView2()?;
      if let Err(error) = social_activity::install(&core, app.clone(), service) {
        log::warn!("[LagomAlerts] Could not observe the service counter: {error}");
      }
      let notifications = core.cast::<ICoreWebView2_24>()?;
      let mut token = 0;
      notifications.add_NotificationReceived(
        &NotificationReceivedEventHandler::create(Box::new(move |_, args| {
          let Some(args) = args else {
            return Ok(());
          };
          let origin = read_web_string(|value| args.SenderOrigin(value), 2048)?;
          if !trusted_origin(service, &origin) {
            return Ok(());
          }
          let notification = args.Notification()?;
          args.SetHandled(true)?;
          if !is_service_enabled(service) || !can_notify(&app) {
            let _ = notification.ReportClosed();
            return Ok(());
          }
          let mut is_silent = windows_core::BOOL::from(true);
          let _ = notification.IsSilent(&mut is_silent);
          let volume = if is_silent.as_bool() {
            0
          } else {
            SOUND_VOLUME.load(Ordering::Relaxed)
          };
          let (title, body, icon, avatar_url) = if crate::platform::workspace_privacy::is_locked() {
            let (title, body, icon) = private_preview(service);
            (title, body, icon, None)
          } else {
            let title = read_web_string(|value| notification.Title(value), MAX_TITLE * 4).unwrap_or_default();
            let body = read_web_string(|value| notification.Body(value), MAX_BODY * 4).unwrap_or_default();
            let raw_icon = read_web_string(|value| notification.IconUri(value), MAX_ICON).unwrap_or_default();
            let avatar_url = avatar::trusted_url(service, &raw_icon);
            let icon = valid_icon(&raw_icon).then_some(raw_icon);
            (title, body, icon, avatar_url)
          };
          let Some(mut content) = make_content(service, title, body, icon, volume) else {
            let _ = notification.ReportClosed();
            return Ok(());
          };
          let replaces = social_activity::record_web_notification(service);
          if replaces.is_some() {
            content.volume = 0.0;
          }
          offer_notice(
            &app,
            Notice {
              content,
              target: Target::Web(notification),
              avatar_url,
              replaces,
            },
          );
          Ok(())
        })),
        &mut token,
      )?;
      let mut permissions = 0;
      let permission = core.add_PermissionRequested(
        &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
          let Some(args) = args else {
            return Ok(());
          };
          let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
          args.PermissionKind(&mut kind)?;
          if kind != COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS {
            return Ok(());
          }
          let origin = read_web_string(|value| args.Uri(value), 2048)?;
          if is_service_enabled(service) && trusted_origin(service, &origin)
            && let Ok(temporary) = args.cast::<ICoreWebView2PermissionRequestedEventArgs3>()
          {
            temporary.SetSavesInProfile(false)?;
            args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW)?;
          }
          Ok(())
        })),
        &mut permissions,
      );
      if permission.is_err() {
        let _ = notifications.remove_NotificationReceived(token);
      } else if let Err(error) = apply_profile_permission(&core, service, is_service_enabled(service)) {
        log::debug!("[LagomAlerts] Could not initialize service notification permission: {error}");
      }
      permission
    };
    if let Err(error) = install() {
      log::debug!("[LagomAlerts] WebView2 notification integration unavailable: {error}");
    }
  })
}

fn fallback_text(service: Service, channel: social_activity::FallbackChannel) -> &'static str {
  match (service, channel) {
    (Service::Instagram, social_activity::FallbackChannel::Inbox) => "Новое сообщение в Direct",
    (Service::X, social_activity::FallbackChannel::Inbox) => "Новое личное сообщение",
    (Service::X, social_activity::FallbackChannel::Notifications) => "Новое уведомление от подписок",
    (Service::Instagram, social_activity::FallbackChannel::Notifications) => "Новое уведомление",
    _ => "Новая активность",
  }
}

fn offer_social_activity(
  app: &AppHandle,
  service: Service,
  ticket: u64,
  channel: social_activity::FallbackChannel,
) {
  let volume = SOUND_VOLUME.load(Ordering::Relaxed);
  let Some(content) = make_content(
    service,
    service.name().to_owned(),
    fallback_text(service, channel).to_owned(),
    None,
    volume,
  ) else {
    return;
  };
  offer_notice(app, Notice { content, target: Target::SocialActivity(ticket), avatar_url: None, replaces: None });
}

fn offer_rich_social_notice(app: &AppHandle, service: Service, item: social_enrich::RichNoticeItem) {
  if !is_service_enabled(service) || !can_notify(app) {
    return;
  }
  let mut hasher = DefaultHasher::new();
  (service.name(), &item.id).hash(&mut hasher);
  let external_key = hasher.finish();
  let volume = SOUND_VOLUME.load(Ordering::Relaxed);
  let avatar_url = item.avatar_url.as_deref().and_then(|raw| avatar::trusted_url(service, raw));
  let url = item
    .target_url
    .as_deref()
    .filter(|raw| trusted_origin(service, raw))
    .and_then(|raw| Url::parse(raw).ok());
  let Some(mut content) = make_content(service, item.title, item.body, None, volume) else {
    return;
  };
  let replaces = social_activity::record_web_notification(service);
  if replaces.is_some() {
    content.volume = 0.0;
  }
  offer_notice(
    app,
    Notice {
      content,
      target: Target::SocialRich { external_key, url },
      avatar_url,
      replaces,
    },
  );
}

#[tauri::command]
pub(crate) async fn relay_lagom_telegram_notice(
  webview: Webview,
  notice: TelegramNotice,
) -> Result<bool, String> {
  if webview.label() != "main" {
    return Err("Only the main view may display notices".into());
  }
  let app = webview.app_handle().clone();
  let lock_sequence = LOCK_SEQUENCE.load(Ordering::Relaxed);
  if !can_notify(&app) {
    return Ok(crate::platform::workspace_privacy::is_locked());
  }
  let Some(content) = make_content(
    Service::Telegram,
    notice.title,
    notice.body,
    notice.icon,
    if notice.is_silent { 0 } else { notice.volume },
  ) else {
    return Ok(false);
  };
  let ui = app.clone();
  let (send, receive) = tokio::sync::oneshot::channel();
  app
    .run_on_main_thread(move || {
      let mut notice = Notice {
        content,
        target: Target::Telegram(notice.target),
        avatar_url: None,
        replaces: None,
      };
      let crossed_lock = lock_sequence != LOCK_SEQUENCE.load(Ordering::Relaxed);
      if crossed_lock {
        notice.hide_preview();
      }
      let accepted = offer_notice(&ui, notice);
      // Текст, полученный перед блокировкой, не должен уйти в системное превью.
      let _ = send.send(accepted || crossed_lock || crate::platform::workspace_privacy::is_locked());
    })
    .map_err(|error| error.to_string())?;
  receive.await.map_err(|error| error.to_string())
}

fn make_content(
  service: Service,
  title: String,
  body: String,
  icon: Option<String>,
  volume: u8,
) -> Option<Content> {
  let redacted = crate::platform::workspace_privacy::is_locked();
  let (title, body, icon) = if redacted {
    private_preview(service)
  } else {
    (title, body, icon)
  };
  let mut title = bounded_text(&title, MAX_TITLE);
  let mut body = bounded_text(&body, MAX_BODY);
  if title.is_empty() && body.is_empty() {
    if service == Service::Telegram {
      return None;
    }
    (title, body, _) = private_preview(service);
  }
  let icon = icon.filter(|value| valid_icon(value));
  Some(Content {
    service,
    title,
    body,
    icon,
    id: Uuid::new_v4(),
    redacted,
    volume: f64::from(volume.min(10)) / 10.0,
  })
}

fn bounded_text(value: &str, limit: usize) -> String {
  value
    .trim()
    .chars()
    .filter(|character| !character.is_control() || *character == '\n')
    .take(limit)
    .collect()
}

fn private_preview(service: Service) -> (String, String, Option<String>) {
  (service.name().to_string(), "Новое уведомление".to_string(), None)
}

pub(crate) fn clear_for_workspace_lock(app: &AppHandle) -> bool {
  let sequence = LOCK_SEQUENCE.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
  let (preparing, pending, delivered) = CENTER.with_borrow_mut(|center| {
    (center.preparing.take(), center.pending.drain(), std::mem::take(&mut center.delivered))
  });
  for entry in &delivered {
    entry.notification.hide();
  }
  let context = system::Context::new(notice_smoke_profile());
  let removed = context.clear_history();
  preparing.into_iter().chain(pending).for_each(close_notice);
  for mut entry in delivered {
    entry.notification.remove_photo();
    report_closed(entry.target);
  }
  if let Err(error) = removed {
    log::warn!("[LagomAlerts] Could not clear Windows notification history: {error}");
    retry_locked_history(app, sequence, Duration::from_secs(1));
    return false;
  }
  true
}

fn retry_locked_history(app: &AppHandle, sequence: u64, delay: Duration) {
  let app = app.clone();
  tauri::async_runtime::spawn(async move {
    tokio::time::sleep(delay).await;
    schedule_ui(&app, move |app| {
      if crate::platform::workspace_privacy::is_locked() && LOCK_SEQUENCE.load(Ordering::Relaxed) == sequence
        && system::Context::new(notice_smoke_profile()).clear_history().is_err() {
        retry_locked_history(app, sequence, (delay * 2).min(Duration::from_secs(30)));
      }
    });
  });
}

fn offer_notice(app: &AppHandle, mut notice: Notice) -> bool {
  if !can_notify(app) || !is_service_enabled(notice.content.service) {
    close_notice(notice);
    return false;
  }
  if crate::platform::workspace_privacy::is_locked() {
    notice.hide_preview();
  }
  let now = Instant::now();
  let duplicate_key = notice.duplicate_key();
  let (expired, accepted, present) = CENTER.with_borrow_mut(|center| {
    let expired = center.pending.expire(now);
    let accepted = center.pending.offer(notice, now, duplicate_key);
    (expired, accepted, center.preparing.is_none())
  });
  expired.for_each(close_notice);
  match accepted {
    Offer::Accepted => {
      if present { schedule_ui(app, show_next); }
      true
    }
    Offer::Duplicate(notice) => {
      close_notice(notice);
      true
    }
    Offer::Full(notice) => {
      close_notice(notice);
      false
    }
  }
}

fn report_closed(target: Target) {
  if let Target::Web(notification) = target {
    let _ = unsafe { notification.ReportClosed() };
  }
}

fn close_notice(notice: Notice) { report_closed(notice.target); }

fn schedule_ui(app: &AppHandle, action: impl FnOnce(&AppHandle) + Send + 'static) {
  let app = app.clone();
  tauri::async_runtime::spawn(async move {
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || action(&ui));
  });
}

fn show_next(app: &AppHandle) {
  if CENTER.with_borrow(|center| center.preparing.is_some()) {
    return;
  }
  if !can_notify(app) {
    CENTER.with_borrow_mut(|center| center.pending.drain()).for_each(close_notice);
    return;
  }
  let (expired, notice) = CENTER.with_borrow_mut(|center| {
    (center.pending.expire(Instant::now()), center.pending.pop())
  });
  expired.for_each(close_notice);
  let Some(mut notice) = notice else { return; };
  if !is_service_enabled(notice.content.service) {
    close_notice(notice);
    schedule_ui(app, show_next);
    return;
  }
  if crate::platform::workspace_privacy::is_locked() {
    notice.hide_preview();
  }
  let icon = notice.content.icon.take();
  let url = notice.avatar_url.take();
  let id = notice.content.id;
  let redacted = notice.content.redacted || crate::platform::workspace_privacy::is_locked();
  let service = notice.content.service;
  let smoke = notice_smoke_profile();
  CENTER.with_borrow_mut(|center| center.preparing = Some(notice));
  let app = app.clone();
  tauri::async_runtime::spawn(async move {
    let photo = if redacted {
      None
    } else if let Some(decoded) = icon.as_deref().and_then(avatar::decode) {
      Some(decoded)
    } else if let Some(url) = url {
      tokio::time::timeout(AVATAR_WAIT, avatar::fetch(url)).await.ok().flatten()
    } else {
      None
    };
    let fallback_smoke = smoke.clone();
    let prepared = tokio::task::spawn_blocking(move || {
      system::prepare_image(smoke.as_deref(), id, redacted, service, photo)
    })
    .await
    .unwrap_or_else(|_| system::prepare_image(fallback_smoke.as_deref(), id, redacted, service, None));
    schedule_ui(&app, move |ui| {
      let notice = CENTER.with_borrow_mut(|center| center.preparing.take_if(|notice| notice.content.id == id));
      if let Some(notice) = notice {
        show_system_toast(ui, notice, prepared);
        show_next(ui);
      }
    });
  });
}

fn show_system_toast(app: &AppHandle, mut notice: Notice, prepared: system::PreparedImage) {
  let id = notice.content.id;
  let service = notice.content.service;
  if !can_notify(app) || !is_service_enabled(service) {
    close_notice(notice);
    return;
  }
  if let Target::SocialActivity(ticket) = &notice.target
    && !social_activity::fallback_still_current(service, *ticket) {
    return;
  }
  if crate::platform::workspace_privacy::is_locked() {
    notice.hide_preview();
  }
  let context = system::Context::new(notice_smoke_profile());
  let ui = app.clone();
  let notification = match context.show(&notice.content, prepared, notice.replaces.is_some(), move |outcome| {
    schedule_ui(&ui, move |ui| finish_notice(ui, id, outcome));
  }) {
    Ok(notification) => notification,
    Err(error) => {
      context.record("unavailable", Some(id), serde_json::json!({ "service": service.name() }));
      log::warn!("[LagomAlerts] Could not post the Windows notification: {error}");
      close_notice(notice);
      return;
    }
  };
  let web = match &notice.target {
    Target::Web(notification) => Some(notification.clone()),
    Target::SocialActivity(_) => {
      social_activity::record_fallback_shown(service, id);
      None
    }
    Target::Telegram(_) | Target::SocialRich { .. } => None,
  };
  let expired = CENTER.with_borrow_mut(|center| {
    let now = Instant::now();
    let mut expired = Vec::new();
    if let Some(previous) = notice.replaces
      && let Some(index) = center.delivered.iter().position(|entry| entry.id == previous) {
      expired.extend(center.delivered.remove(index));
    }
    while center.delivered.front().is_some_and(|entry| now.duration_since(entry.since) >= system::EXPIRATION) {
      expired.extend(center.delivered.pop_front());
    }
    if center.delivered.len() >= MAX_SHOWN {
      expired.extend(center.delivered.pop_front());
    }
    center.delivered.push_back(Delivered {
      id, service, target: notice.target, redacted: notice.content.redacted, since: now, notification,
    });
    expired
  });
  for mut entry in expired {
    entry.notification.hide();
    if let Err(error) = context.remove_from_history(entry.id) {
      log::debug!("[LagomAlerts] Could not retire a Windows notification: {error}");
    }
    entry.notification.remove_photo();
    report_closed(entry.target);
  }
  if let Some(notification) = web {
    let _ = unsafe { notification.ReportShown() };
  }
  if !crate::platform::workspace_privacy::is_locked() {
    let _ = app.emit_to("main", "relay-lagom-notice-delivered", serde_json::json!({ "service": service }));
  }
}

fn finish_notice(app: &AppHandle, id: Uuid, outcome: system::Outcome) {
  let entry = CENTER.with_borrow_mut(|center| {
    let index = center.delivered.iter().position(|entry| entry.id == id)?;
    center.delivered.remove(index)
  });
  let Some(mut entry) = entry else { return; };
  entry.notification.remove_photo();
  system::Context::new(notice_smoke_profile()).record("finished", Some(id), serde_json::json!({
    "activated": outcome == system::Outcome::Activated, "failed": outcome == system::Outcome::Failed,
  }));
  if outcome != system::Outcome::Activated || crate::platform::workspace_privacy::is_locked() {
    report_closed(entry.target);
    return;
  }
  let service = entry.service;
  let target = match entry.target {
    Target::Web(notification) => {
      unsafe {
        if entry.redacted {
          let _ = notification.ReportClosed();
        } else {
          let _ = notification.ReportClicked();
        }
      }
      None
    }
    Target::Telegram(target) => (!entry.redacted).then_some(target),
    Target::SocialActivity(_) => None,
    Target::SocialRich { url, .. } => {
      if !entry.redacted
        && let Some(target_url) = url
        && trusted_origin(service, target_url.as_str())
      {
        let label = match service {
          Service::X => Some("x_webview"),
          Service::Instagram => Some("instagram_webview"),
          Service::Telegram => None,
        };
        if let Some(view) = label.and_then(|name| app.get_webview(name)) {
          let url_string = target_url.to_string();
          let _ = view.with_webview(move |platform| unsafe {
            if let Ok(core) = platform.controller().CoreWebView2() {
              let _ = core.Navigate(&HSTRING::from(url_string));
            }
          });
        }
      }
      None
    }
  };
  crate::mark_user_opened_relay();
  let _ = app.emit_to(
    "main",
    "relay-lagom-notice-opened",
    serde_json::json!({ "service": service, "target": target }),
  );
  if let Some(main) = app.get_window("main") {
    let _ = main.show();
    let _ = main.unminimize();
    let _ = main.set_focus();
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn verifies_provider_origin_and_does_not_cross_profiles() {
    assert!(trusted_origin(Service::X, "https://x.com:443/"));
    assert!(trusted_origin(
      Service::Instagram,
      "https://www.instagram.com/"
    ));
    assert!(!trusted_origin(Service::X, "https://www.instagram.com/"));
    assert!(!trusted_origin(Service::X, "https://x.com.evil.example/"));
    assert!(!trusted_origin(Service::X, "https://bad@x.com/"));
    assert!(!trusted_origin(Service::X, "https://x.com:444/"));
  }

  #[test]
  fn only_bounded_raster_icons_are_rendered() {
    assert!(valid_icon("data:image/png;base64,YQ=="));
    assert!(!valid_icon("data:image/svg+xml;base64,YQ=="));
    assert!(!valid_icon("file:///avatar.png"));
    assert!(!valid_icon("https://example.org/avatar.png"));
    assert!(!valid_icon("data:image/png;base64,=YQ="));
  }

  #[test]
  fn renders_text_and_keeps_inserted_markup_as_text() {
    assert_eq!(bounded_text(" <b>\n\0Привет</b> ", 64), "<b>\nПривет</b>");
    assert_eq!(bounded_text("Бе́реста", 2), "Бе");
  }

  #[test]
  fn social_rich_notice_deduplicates_and_redacts_target_on_lock() {
    let url = Url::parse("https://www.instagram.com/direct/t/99/").unwrap();
    let mut notice = Notice {
      content: make_content(Service::Instagram, "Алиса · Direct".into(), "Привет!".into(), None, 5).unwrap(),
      target: Target::SocialRich { external_key: 42, url: Some(url) },
      avatar_url: Some(Url::parse("https://instagram.fiev22-1.fna.fbcdn.net/a.jpg").unwrap()),
      replaces: None,
    };
    assert_eq!(notice.duplicate_key(), Some(42));
    notice.hide_preview();
    assert!(notice.content.redacted);
    assert!(notice.avatar_url.is_none());
    assert!(matches!(notice.target, Target::SocialRich { url: None, .. }));
    assert_eq!(
      fallback_text(Service::Instagram, social_activity::FallbackChannel::Inbox),
      "Новое сообщение в Direct"
    );
    assert_eq!(
      fallback_text(Service::X, social_activity::FallbackChannel::Notifications),
      "Новое уведомление от подписок"
    );
  }
}
