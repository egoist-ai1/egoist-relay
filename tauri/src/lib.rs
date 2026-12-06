use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{LogicalPosition, Manager};
use url::Url;
use uuid::Uuid;

mod fs_guard;
mod media;
pub mod multi_app;
#[cfg(windows)]
mod notifications;
#[cfg(not(windows))]
mod notifications {
  #[tauri::command]
  pub(crate) fn relay_lagom_telegram_notice(notice: serde_json::Value) -> bool {
    let _ = notice;
    false
  }
}
mod platform;
mod research;
mod services;
mod shell_state;
mod tray;
pub mod update;

use crate::platform::window::{WINDOW_STATES, WindowState};
#[cfg(any(windows, test))]
use crate::platform::window_chrome;
#[cfg(target_os = "macos")]
use crate::platform::mac;
use crate::platform::runtime;
use crate::platform::native_theme;
use crate::media::{inline_media, media_operations, social_share, social_stage, telegram_download_queue};
use crate::research::bridge as research_bridge;
use crate::research::social as research_social;
use crate::services::{bot_api, bot_web_apps, deeplink, youtube_player};

static RESEARCH_HEADLESS: LazyLock<AtomicBool> = LazyLock::new(|| AtomicBool::new(
  std::env::args_os().any(|argument| argument == "--research-headless")
));

pub(crate) fn mark_user_opened_relay() {
  RESEARCH_HEADLESS.store(false, Ordering::Release);
}

#[cfg(target_os = "macos")]
mod mac;

#[derive(Debug)]
pub struct AppStateStruct {
  pub notification_count: i32,
  pub is_muted: bool,
}

impl Default for AppStateStruct {
  fn default() -> Self {
    Self {
      notification_count: 0,
      is_muted: false,
    }
  }
}

pub type AppState = Mutex<AppStateStruct>;

pub const TRAFFIC_LIGHT_POSITION_OVERLAY_LEGACY: LogicalPosition<f64> = LogicalPosition::new(26.0, 46.0);
pub const TRAFFIC_LIGHT_POSITION_OVERLAY_26: LogicalPosition<f64> = LogicalPosition::new(26.0, 50.0);
pub const TRAFFIC_LIGHT_POSITION_OVERLAY_MOBILE_LEGACY: LogicalPosition<f64> = LogicalPosition::new(16.0, 30.0);
pub const TRAFFIC_LIGHT_POSITION_OVERLAY_MOBILE_26: LogicalPosition<f64> = LogicalPosition::new(16.0, 34.0);
pub const TRAFFIC_LIGHT_POSITION_DEFAULT: LogicalPosition<f64> = LogicalPosition::new(14.0, 19.0);

pub static TRAFFIC_LIGHT_POSITION_OVERLAY: LazyLock<LogicalPosition<f64>> = LazyLock::new(|| {
  if let tauri_plugin_os::Version::Semantic(major, _, _) = tauri_plugin_os::version() {
      if major >= 26 {
          return TRAFFIC_LIGHT_POSITION_OVERLAY_26;
      }
  }
  TRAFFIC_LIGHT_POSITION_OVERLAY_LEGACY
});

pub static TRAFFIC_LIGHT_POSITION_OVERLAY_MOBILE: LazyLock<LogicalPosition<f64>> = LazyLock::new(|| {
  if let tauri_plugin_os::Version::Semantic(major, _, _) = tauri_plugin_os::version() {
      if major >= 26 {
          return TRAFFIC_LIGHT_POSITION_OVERLAY_MOBILE_26;
      }
  }
  TRAFFIC_LIGHT_POSITION_OVERLAY_MOBILE_LEGACY
});

pub static LAST_URL: LazyLock<std::sync::Mutex<String>> =
  LazyLock::new(|| std::sync::Mutex::new(BASE_URL.to_string()));

pub const DEFAULT_WINDOW_TITLE: &str = match std::option_env!("APP_TITLE") {
  Some(title) => title,
  None => "Р вЂР ВµРЎР‚Р ВµРЎРѓРЎвЂљР В°",
};

pub const BASE_URL: &str = match std::option_env!("BASE_URL") {
  Some(url) => url,
  None => "http://localhost:1234",
};

pub(crate) fn strip_hash_from_url(url: &str) -> String {
  if let Ok(mut parsed_url) = Url::parse(url) {
    parsed_url.set_fragment(None);
    parsed_url.to_string()
  } else {
    url.to_string()
  }
}

pub(crate) fn save_window_url(app: &tauri::AppHandle, window_label: &str) {
  if let Some(webview) = app.get_webview(window_label) {
    if let Ok(current_url) = webview.url() {
      let url_without_hash = strip_hash_from_url(current_url.as_str());
      if let Ok(mut last_url) = LAST_URL.lock() {
        *last_url = url_without_hash;
      }
    }
  }
}

pub(crate) fn is_background_control() -> bool {
  std::env::var("EGOIST_RELAY_CONTROL_MODE").as_deref() == Ok("background")
    || std::env::var("EGOIST_RELAY_SMOKE_TEST").as_deref() == Ok("1")
}

pub(crate) fn is_research_headless() -> bool {
  RESEARCH_HEADLESS.load(Ordering::Acquire)
}

pub(crate) fn should_avoid_foreground() -> bool {
  is_background_control() || is_research_headless()
    || std::env::args().any(|argument| argument == "--start-hidden")
}

#[tauri::command]
fn relay_control_status(app: tauri::AppHandle) -> serde_json::Value {
  let windows = app.windows();
  serde_json::json!({
    "enabled": std::env::var("EGOIST_RELAY_CONTROL_MODE").as_deref() == Ok("background"),
    "background": is_background_control(),
    "isolatedTest": std::env::var("EGOIST_RELAY_SMOKE_TEST").as_deref() == Ok("1"),
    "downloadProbeVersion": if crate::fs_guard::smoke_download_directory().is_some() { 1 } else { 0 },
    "appPid": std::process::id(),
    "mainLabel": "main",
    "mainWindowPresent": windows.contains_key("main"),
    "primaryWindowCount": usize::from(windows.contains_key("main")),
    "legacyTelegramWindowCount": windows.keys().filter(|label| Uuid::parse_str(label).is_ok()).count(),
    "updaterEnabled": update::updater_enabled(),
    "networkMode": "system",
    "youtubeEmbedReferer": youtube_player::diagnostics()
  })
}

pub fn run() {
  let is_smoke_test = std::env::var("EGOIST_RELAY_SMOKE_TEST").as_deref() == Ok("1");
  let mut context = tauri::generate_context!();
  if let Some(main) = context.config_mut().app.windows.iter_mut().find(|window| window.label == "main") {
    main.create = false;
  }
  if should_avoid_foreground() {
    for window in &mut context.config_mut().app.windows {
      window.visible = false;
      window.focus = false;
    }
  }
  if is_smoke_test {
    let profile = std::env::var_os("EGOIST_RELAY_TEST_PROFILE")
      .map(std::path::PathBuf::from)
      .filter(|path| path.is_absolute() && path.is_dir())
      .expect("Smoke checks require an existing absolute EGOIST_RELAY_TEST_PROFILE");
    context.config_mut().identifier = "com.egoist.relay.smoke".to_string();
    for window in &mut context.config_mut().app.windows {
      window.visible = false;
      window.focus = false;
      window.data_directory = Some(profile.join("main"));
    }
  }
  // Info Р Т‘Р В»РЎРЏ Р Р†РЎРѓР ВµР С–Р С•, Debug Р Т‘Р В»РЎРЏ РЎРѓР Р†Р С•Р ВµР С–Р С• Р С”Р С•Р Т‘Р В°; 2 Р СљР вЂ Р Р…Р В° РЎвЂћР В°Р в„–Р В», РЎвЂљРЎР‚Р С‘ РЎвЂћР В°Р в„–Р В»Р В° Р Р† Р С‘РЎРѓРЎвЂљР С•РЎР‚Р С‘Р С‘
  let mut log_builder = tauri_plugin_log::Builder::default()
    .level(log::LevelFilter::Info)
    .level_for("app_lib", log::LevelFilter::Debug)
    .max_file_size(2 * 1024 * 1024)
    .rotation_strategy(tauri_plugin_log::RotationStrategy::KeepSome(3));
  if is_smoke_test {
    let profile = std::path::PathBuf::from(std::env::var_os("EGOIST_RELAY_TEST_PROFILE").unwrap());
    log_builder = log_builder.clear_targets().target(tauri_plugin_log::Target::new(
      tauri_plugin_log::TargetKind::Folder { path: profile.join("logs"), file_name: Some("relay".to_string()) },
    ));
  }
  let app = tauri::Builder::default()
    .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
      if is_background_control() || args.iter().any(|argument| argument == "--start-hidden") {
        return;
      }
      if args.iter().any(|argument| argument == "--research-recover-existing")
        && !args.iter().any(|argument| argument == "--research-headless")
      {
        return;
      }
      if args.iter().any(|argument| argument == "--research-headless") {
        if let Err(reason) = research_bridge::start(app) {
          log::warn!("[EgoistRelay] Research helper recovery unavailable: {reason}");
        }
        return;
      }
      deeplink::accept_web_argument(app, args.into_iter().skip(1));
      mark_user_opened_relay();
      if let Some(window) = app.get_window("main") {
        window.show().unwrap_or_default();
        window.unminimize().unwrap_or_default();
        window.set_focus().unwrap_or_default();
        // Р вЂРЎС“Р Т‘Р С‘РЎвЂљ РЎС“РЎРѓРЎвЂ№Р С—Р В»РЎвЂР Р…Р Р…РЎвЂ№Р в„– РЎРѓР ВµРЎР‚Р Р†Р С‘РЎРѓ, Р Р…Р Вµ Р С—Р С•Р В»Р В°Р С–Р В°РЎРЏРЎРѓРЎРЉ Р Р…Р В° РЎРѓР С•Р В±РЎвЂ№РЎвЂљР С‘Р Вµ Focused
        multi_app::refresh_main_window_visibility(app);
      } else if let Err(error) = create_main_window(app) {
        log::error!("Failed to restore the main Relay window: {error}");
      }
    }))
    .plugin(tauri_plugin_os::init())
    .plugin(tauri_plugin_fs::init())
    .plugin(tauri_plugin_shell::init())
    .plugin(log_builder.build())
    .plugin(tauri_plugin_deep_link::init())
    .plugin(tauri_plugin_process::init());

  // Р вЂ™ Windows Telegram Р С‘РЎРѓР С—Р С•Р В»РЎРЉР В·РЎС“Р ВµРЎвЂљ WinRT, Р В° РЎРѓР С•РЎвЂ Р С‘Р В°Р В»РЎРЉР Р…РЎвЂ№Р С РЎРѓРЎвЂљРЎР‚Р В°Р Р…Р С‘РЎвЂ Р В°Р С Р Р…РЎС“Р В¶Р ВµР Р… Р С‘РЎРѓРЎвЂ¦Р С•Р Т‘Р Р…РЎвЂ№Р в„– Web Notification API.
  #[cfg(not(windows))]
  let app = app.plugin(tauri_plugin_notification::init());

  let app = app.on_window_event(|window, event| match event {
    tauri::WindowEvent::Resized(_) if window.label() == "main" => {
      multi_app::on_main_window_resize(&window.app_handle());
    }
    tauri::WindowEvent::Focused(true) if window.label() == "main" => {
      multi_app::refresh_main_window_visibility(window.app_handle());
    }
    tauri::WindowEvent::Focused(false) if window.label() == "main" => {
      multi_app::refresh_notification_retries(window.app_handle());
    }
    tauri::WindowEvent::CloseRequested { api, .. } => {
      if window.label() == "main" {
        // The primary Relay window stays alive while authentication popups close normally
        save_window_url(&window.app_handle(), window.label());

        #[cfg(target_os = "macos")]
        window.app_handle().hide().unwrap_or_default();
        #[cfg(not(target_os = "macos"))]
        window.hide().unwrap_or_default();
        api.prevent_close();
        multi_app::on_main_window_hidden(window.app_handle());
      }
    }
    tauri::WindowEvent::ThemeChanged(_) => {
      #[cfg(target_os = "macos")]
      if let Some(base_window) = window.app_handle().get_window(window.label()) {
        if let Ok(mut states) = WINDOW_STATES.lock() {
          if let Some(state) = states.get_mut(window.label()) {
            let title = if state.is_overlay {
              "".to_string()
            } else {
              state.title.clone()
            };
            let traffic_position = if state.is_overlay {
              if state.is_mobile {
                *TRAFFIC_LIGHT_POSITION_OVERLAY_MOBILE
              } else {
                *TRAFFIC_LIGHT_POSITION_OVERLAY
              }
            } else {
              TRAFFIC_LIGHT_POSITION_DEFAULT
            };
            mac::update_window_title(base_window.clone(), title, traffic_position);
          }
        }
      }
    }
    tauri::WindowEvent::Destroyed => {
      if let Ok(mut states) = WINDOW_STATES.lock() {
        states.remove(window.label());
      }
    }
    _ => {}
  });

  let app = app.setup(|app| {
    multi_app::note_main_thread();
    shell_state::register_social_overlay_hook(multi_app::set_social_overlay);
    shell_state::register_workspace_cover_hook(bot_web_apps::hide_for_workspace);
    shell_state::register_service_ready_hook(research_social::service_ready);
    media::media_types::register_cancel_capture_hook(social_share::cancel_detached_capture);
    media::media_types::register_release_stage_hook(social_stage::release_request);
    crate::research::spool::register_publisher(research_bridge::publish);
    if std::env::args_os().any(|argument| argument == "--research-recover-existing") {
      // This transient controller must hand off to the existing owner or exit before account initialization.
      std::process::exit(0);
    }
    // Manage app state
    app.manage(AppState::new(AppStateStruct::default()));
    // Р СћРЎС“Р Р…Р Р…Р ВµР В»РЎРЉ Р С—Р С•Р Т‘Р Р…Р С‘Р СР В°Р ВµРЎвЂљРЎРѓРЎРЏ Р Т‘Р С• Р С•Р С”Р С•Р Р…: WebView Р С—Р С•Р В»РЎС“РЎвЂЎР В°РЎР‹РЎвЂљ Р С—Р С•РЎР‚РЎвЂљ SOCKS Р С—РЎР‚Р С‘ РЎРѓР С•Р В·Р Т‘Р В°Р Р…Р С‘Р С‘; Р В±Р ВµР В· РЎвЂљРЎС“Р Р…Р Р…Р ВµР В»РЎРЏ Р С—РЎР‚Р С•Р С”РЎРѓР С‘ РЎРѓР СР С•РЎвЂљРЎР‚Р С‘РЎвЂљ Р Р…Р В° Р В·Р В°Р С”РЎР‚РЎвЂ№РЎвЂљРЎвЂ№Р в„– Р С—Р С•РЎР‚РЎвЂљ
    if let Err(err) = inline_media::initialize(app.handle()) {
      log::warn!("[EgoistRelay] Cannot clean temporary media: {err}");
    }
    if let Err(error) = media_operations::initialize(app.handle()) {
      log::warn!("[EgoistRelay] Media journal unavailable: {error}");
    }

    deeplink::setup(app.handle());

    // Собственное автообновление (плагин tauri-plugin-updater не используется)
    update::commands::start(app.handle());

    crate::tray::TrayManager::init(app.handle().clone())?;
    if let Err(error) = research_bridge::start(app.handle()) {
      log::warn!("[EgoistRelay] Research bridge unavailable: {error}");
    }
    create_main_window(app.handle()).map_err(std::io::Error::other)?;

    Ok(())
  });

  let app = app.invoke_handler(tauri::generate_handler![
    mark_title_bar_overlay,
    set_notifications_count,
    notifications::relay_lagom_telegram_notice,
    set_window_title,
    open_new_window_cmd,
    save_current_url,
    set_menu_translations,
    relay_control_status,
    runtime::relay_mcp_launch_config,
    deeplink::relay_take_deep_links,
    research_bridge::relay_research_ready,
    research_bridge::relay_research_reply,
    research_bridge::relay_research_media_chunk,
    research_social::relay_research_social_reply,
    multi_app::relay_media_download_file_name,
    multi_app::relay_media_download_prepare,
    multi_app::multi_set_content_visible,
    multi_app::relay_media_operation_source,
    multi_app::multi_set_active_app,
    multi_app::multi_prewarm_x,
    multi_app::multi_prewarm_instagram,
    multi_app::multi_update_x_bounds,
    multi_app::multi_x_navigate,
    multi_app::multi_instagram_navigate,
    multi_app::multi_open_external,
    bot_web_apps::relay_mini_app_open,
    bot_web_apps::relay_mini_app_update,
    bot_web_apps::relay_mini_app_reload,
    bot_web_apps::relay_mini_app_send,
    bot_web_apps::relay_mini_app_close,
    media_operations::relay_media_operations_list,
    media_operations::relay_media_operation_action,
    media_operations::relay_media_operation_revision,
    media_operations::relay_library_list,
    media_operations::relay_library_action,
    telegram_download_queue::relay_telegram_download_queue,
    social_share::multi_social_detach,
    social_share::multi_social_restore,
    social_share::multi_social_release,
    social_share::multi_social_overlay,
    social_share::multi_social_set_labels,
    social_share::multi_social_cancel_media,
    social_share::multi_social_read_media,
    social_share::multi_social_save_media,
    social_stage::relay_social_stage_file,
    social_stage::relay_social_read_staged_chunk,
    social_stage::relay_social_release_staged_file,
    inline_media::relay_inline_resolve_media,
    inline_media::relay_inline_save_media,
    inline_media::relay_inline_cancel_media,
    native_theme::relay_set_theme,
    crate::multi_app::relay_cache::relay_clear_webview_cache,
    bot_api::telegram_bot_api,
    services::telegram_cdn::relay_telegram_cdn_endpoint,
    update::commands::update_check,
    update::commands::update_install,
    update::commands::update_get_mode,
    update::commands::update_set_mode,
  ]);

  app
    .build(context)
    .expect("error while building Egoist Relay")
    .run(|_app, event| match event {
      tauri::RunEvent::Exit => {
        // Р С›РЎвЂљР СР ВµРЎвЂљР С”Р В° РЎв‚¬РЎвЂљР В°РЎвЂљР Р…Р С•Р С–Р С• Р Р†РЎвЂ№РЎвЂ¦Р С•Р Т‘Р В°: РЎРѓР В±Р С•Р С‘ Р Т‘Р С•РЎвЂЎР ВµРЎР‚Р Р…Р С‘РЎвЂ¦ Р С—РЎР‚Р С•РЎвЂ Р ВµРЎРѓРЎРѓР С•Р Р† Р В±Р ВµР В· Р Р…Р ВµРЎвЂ Р Р† Р В¶РЎС“РЎР‚Р Р…Р В°Р В»Р Вµ Р С•РЎвЂљР В»Р С‘РЎвЂЎР В°РЎР‹РЎвЂљРЎРѓРЎРЏ Р С•РЎвЂљ Р В·Р В°Р С”РЎР‚РЎвЂ№РЎвЂљР С‘РЎРЏ
        log::info!("[EgoistRelay] Exit requested");
        media_operations::flush_journal();
        research_bridge::shutdown();
        inline_media::shutdown();
        social_stage::shutdown();
        // Р СџР С•РЎРѓР В»Р ВµР Т‘Р Р…Р С‘Р С: Xray Р Р…РЎС“Р В¶Р ВµР Р… Р СР С•РЎРѓРЎвЂљРЎС“ Р С‘ Р СР ВµР Т‘Р С‘Р В°-Р Р†Р С•РЎР‚Р С”Р ВµРЎР‚Р В°Р С Р Т‘Р С• Р С‘РЎвЂ¦ Р С•РЎРѓРЎвЂљР В°Р Р…Р С•Р Р†Р С”Р С‘
      }
      _ => {}
    });
}

#[tauri::command]
#[cfg(target_os = "macos")]
fn mark_title_bar_overlay(window: tauri::Window, is_overlay: bool, is_mobile: Option<bool>) {
  use crate::platform::mac;

  let mut is_mobile_val = false;

  if let Ok(mut states) = WINDOW_STATES.lock() {
    if let Some(state) = states.get_mut(window.label()) {
      state.is_overlay = is_overlay;
      // Only `Some` updates the stored flag; `None` keeps the previous value
      if let Some(mobile) = is_mobile {
        state.is_mobile = mobile;
      }
      is_mobile_val = state.is_mobile;
    }
  }

  if is_overlay {
    let position = if is_mobile_val {
      *TRAFFIC_LIGHT_POSITION_OVERLAY_MOBILE
    } else {
      *TRAFFIC_LIGHT_POSITION_OVERLAY
    };

    window
      .set_title_bar_style(tauri::utils::TitleBarStyle::Overlay)
      .unwrap_or_default();

    if let Some(base_window) = window.app_handle().get_window(window.label()) {
      mac::update_window_title(
        base_window.clone(),
        "".to_string(),
        position,
      );
    }
  } else {
    window
      .set_title_bar_style(tauri::utils::TitleBarStyle::Visible)
      .unwrap_or_default();

    // Determine the title we should restore.
    let mut title_to_set = DEFAULT_WINDOW_TITLE.to_string();
    if let Ok(states) = WINDOW_STATES.lock() {
      if let Some(state) = states.get(window.label()) {
        title_to_set = state.title.clone();
      }
    }

    if let Some(base_window) = window.app_handle().get_window(window.label()) {
      mac::update_window_title(
        base_window.clone(),
        title_to_set,
        TRAFFIC_LIGHT_POSITION_DEFAULT,
      );
    }
  }
}

#[tauri::command]
#[cfg(not(target_os = "macos"))]
#[allow(unused_variables)]
fn mark_title_bar_overlay(window: tauri::Window, is_overlay: bool, is_mobile: Option<bool>) {
  // noop
}

#[tauri::command]
fn set_notifications_count(
  window: tauri::Window,
  amount: i32,
  is_muted: bool,
  state: tauri::State<'_, AppState>,
) {
  // Update app state
  if let Ok(mut app_state) = state.lock() {
    app_state.notification_count = amount;
    app_state.is_muted = is_muted;
  }

  crate::tray::set_notifications_count(&window, amount, is_muted);
}

#[tauri::command]
fn set_menu_translations(translations: HashMap<String, String>) {
  crate::tray::set_menu_translations(translations);
}

#[tauri::command]
fn set_window_title(window: tauri::Window, title: String) {
  if let Ok(mut states) = WINDOW_STATES.lock() {
    if let Some(state) = states.get_mut(window.label()) {
      state.title = title.clone();
      if !state.is_overlay {
        window.set_title(&title).unwrap_or_default();
      }
    }
  }
}

#[tauri::command]
async fn open_new_window_cmd(app: tauri::AppHandle, url: String) -> bool {
  open_new_window(app, url).is_ok()
}

#[tauri::command]
fn save_current_url(webview: tauri::Webview) {
  if let Ok(current_url) = webview.url() {
    let url_without_hash = strip_hash_from_url(current_url.as_str());
    if let Ok(mut last_url) = LAST_URL.lock() {
      *last_url = url_without_hash;
    }
  }
}

pub(crate) fn open_new_window(
  app: tauri::AppHandle,
  url: String,
) -> Result<tauri::Window, String> {
  if app.get_window("main").is_none() {
    create_main_window(&app)?;
  }
  let window = app.get_window("main").ok_or("Main Relay window is unavailable")?;
  let webview = app.get_webview("main").ok_or("Main Relay WebView is unavailable")?;
  let current_url = webview.url().map_err(|err| err.to_string())?;
  let base_url = current_url.clone();
  let url = resolve_app_url(&url, &base_url).ok_or_else(|| format!("Disallowed app URL: {url}"))?;
  if url != current_url {
    webview.navigate(url).map_err(|err| err.to_string())?;
  }
  if !should_avoid_foreground() {
    window.show().map_err(|err| err.to_string())?;
    window.unminimize().map_err(|err| err.to_string())?;
    window.set_focus().map_err(|err| err.to_string())?;
  }
  Ok(window)
}

fn create_main_window(app: &tauri::AppHandle) -> Result<tauri::WebviewWindow, String> {
  let config = app.config().app.windows.iter().find(|window| window.label == "main")
    .ok_or("Main window configuration is missing")?;
  let show_on_launch = !should_avoid_foreground();
  let check_telegram_news = std::env::args_os().any(|arg| arg == "--check-telegram-news");
  static DRAFT_CHECK_ASSIGNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
  let check_telegram_draft = if !show_on_launch && !check_telegram_news
    && std::env::args_os().any(|arg| arg == "--check-telegram-draft")
    && !DRAFT_CHECK_ASSIGNED.swap(true, std::sync::atomic::Ordering::Relaxed)
  {
    format!("'{}'", Uuid::new_v4())
  } else {
    "undefined".to_string()
  };
  let main_builder = tauri::WebviewWindowBuilder::from_config(app, config)
    .map_err(|err| err.to_string())?
  .visible(cfg!(not(windows)) && show_on_launch)
  .focused(cfg!(not(windows)) && show_on_launch)
  .disable_drag_drop_handler()
  .initialization_script(&format!(
    "window.tauri = {{ version: '{}', updaterEnabled: {}, youtubePlayerSmoke: {}, checkTelegramNews: {}, checkTelegramDraft: {} }};",
    env!("CARGO_PKG_VERSION"), update::updater_enabled(), youtube_player::smoke_fixture_enabled(),
    check_telegram_news, check_telegram_draft
  ))
  .on_download(|window, event| multi_app::handle_download(&window, "telegram", event));

  // Главное окно (Telegram) тоже ходит в сеть только через туннель; окна с window_features наследуют окружение
  #[cfg(windows)]
  let mut main_builder = main_builder.additional_browser_args(&crate::fs_guard::service_browser_arguments("telegram"));

  if std::env::var("EGOIST_RELAY_SMOKE_TEST").as_deref() == Ok("1") {
    let profile = std::env::var_os("EGOIST_RELAY_TEST_PROFILE")
      .map(std::path::PathBuf::from).filter(|path| path.is_absolute() && path.is_dir())
      .ok_or("Smoke checks require an existing absolute profile")?;
    main_builder = main_builder.data_directory(profile.join("main"));
  }

  let window = main_builder.build().map_err(|err| err.to_string())?;
  #[cfg(windows)]
  if let Err(error) = window_chrome::fit_primary_window(&window) {
    log::warn!("[EgoistRelay] Cannot fit the main window to its monitor: {error}");
  }
  if let Err(error) = multi_app::install_main_native_hooks(&window) {
    log::warn!("[EgoistRelay] Native media shortcuts unavailable: {error}");
  }

  #[cfg(windows)]
  if let Err(error) = youtube_player::configure(&window, &app.config().identifier) {
    log::warn!("[EgoistRelay] {error}");
  }

  if let Ok(mut states) = WINDOW_STATES.lock() {
    let new_state = WindowState {
      title: DEFAULT_WINDOW_TITLE.to_string(),
      is_overlay: cfg!(target_os = "macos"),
      is_mobile: false,
    };
    states.insert("main".to_string(), new_state);
  }

  #[cfg(target_os = "macos")]
  if let Some(base_window) = app.get_window("main") {
    mac::setup_traffic_light_positioner(&base_window, *TRAFFIC_LIGHT_POSITION_OVERLAY);
  }

  // Apply stored notification count to the new window
  if let Some(state) = app.try_state::<AppState>() {
    if let Ok(app_state) = state.lock() {
      crate::tray::set_notifications_count(
        &window.as_ref().window(),
        app_state.notification_count,
        app_state.is_muted,
      );
    }
  }

  #[cfg(windows)]
  if show_on_launch {
    window.show().map_err(|err| err.to_string())?;
    window.set_focus().unwrap_or_default();
  }

  Ok(window)
}

fn resolve_app_url(url: &str, base_url: &Url) -> Option<Url> {
  let url = base_url.join(url).ok()?;

  is_allowed_app_url(&url, base_url).then_some(url)
}

fn is_allowed_app_url(url: &Url, base_url: &Url) -> bool {
  matches!(url.scheme(), "http" | "https" | "tauri")
    && url.scheme() == base_url.scheme()
    && url.host_str() == base_url.host_str()
    && url.port_or_known_default() == base_url.port_or_known_default()
    && url.username().is_empty()
    && url.password().is_none()
}

#[cfg(test)]
mod app_url_tests {
  use super::*;

  #[test]
  fn preserves_local_navigation_and_removes_message_hashes() {
    let base = Url::parse("http://tauri.localhost/").unwrap();
    assert!(resolve_app_url("/#12345", &base).is_some());
    assert_eq!(strip_hash_from_url("http://tauri.localhost/#12345"), "http://tauri.localhost/");
  }

  #[test]
  fn rejects_remote_and_privileged_window_urls() {
    let base = Url::parse("http://tauri.localhost/").unwrap();
    for value in ["https://x.com/", "file:///C:/Windows/", "javascript:alert(1)",
      "http://user@tauri.localhost/", "http://tauri.localhost:9000/", "//example.com/"] {
      assert!(resolve_app_url(value, &base).is_none(), "{value}");
    }
  }
}
