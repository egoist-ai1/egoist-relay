use std::{
  collections::{HashMap, VecDeque},
  sync::{LazyLock, Mutex},
  time::{Duration, Instant},
};

use serde_json::{Value, json};
#[cfg(not(windows))]
use tauri::webview::PageLoadEvent;
use tauri::{
  AppHandle, LogicalPosition, LogicalSize, Manager, Webview, WebviewBuilder, WebviewUrl,
  WindowBuilder, webview::NewWindowResponse,
};
use url::Url;

use crate::research::social_url::*;

const SCRIPT: &str = include_str!("../../../runtime/research/social-read.js");
const MAX_FRAME: usize = 262_144;
const MAX_FILE: u64 = 1_073_741_824;
const MAX_MEDIA: u64 = 2_147_483_648;
#[derive(Clone, PartialEq)]
struct DocumentDispatch {
  id: String,
  nonce: String,
  phase: Phase,
  document_epoch: u64,
}

#[derive(Clone)]
struct NavigationOwner {
  id: String,
  nonce: String,
  phase: Phase,
  account_epoch: String,
  target_index: usize,
  page_index: usize,
}

#[derive(Clone)]
struct DocumentGuard {
  generation: u64,
  navigation_id: u64,
  document_epoch: u64,
  request_id: String,
  request_nonce: String,
  phase: Phase,
  account_epoch: String,
  target_index: usize,
  page_index: usize,
  source: Url,
}

struct Provider {
  state: &'static str,
  reason: &'static str,
  identity: Option<String>,
  account_ref: Option<String>,
  epoch: u64,
  salt: String,
  document_epoch: u64,
  view_generation: u64,
  navigation_id: u64,
  document_navigation_id: u64,
  navigation_owner: Option<NavigationOwner>,
  navigation_observers_ready: bool,
  dispatched: Option<DocumentDispatch>,
  active: Option<Job>,
  queue: VecDeque<Job>,
  last_probe: Option<Instant>,
  /// Р СџР С•Р Т‘РЎР‚РЎРЏР Т‘ Р С—РЎР‚Р С•Р Р†Р В°Р В»Р ВµР Р…Р Р…РЎвЂ№Р Вµ Р С—РЎР‚Р С•Р В±РЎвЂ№ Р С—РЎР‚Р С•Р С–РЎР‚Р ВµР Р†Р В° (Р Т‘Р В»РЎРЏ backoff); РЎРѓР В±РЎР‚Р В°РЎРѓРЎвЂ№Р Р†Р В°Р ВµРЎвЂљРЎРѓРЎРЏ Р С—Р С•Р Т‘РЎвЂљР Р†Р ВµРЎР‚Р В¶Р Т‘РЎвЂР Р…Р Р…РЎвЂ№Р С Р В°Р С”Р С”Р В°РЎС“Р Р…РЎвЂљР С•Р С.
  probe_failures: u32,
  last_busy: Instant,
  view_closing: bool,
}

/// Р Р€РЎРѓРЎвЂљР С•Р в„–РЎвЂЎР С‘Р Р†РЎвЂ№Р в„– Р Р…Р ВµР С—РЎР‚Р С•Р В·РЎР‚Р В°РЎвЂЎР Р…РЎвЂ№Р в„– accountRef Р С‘Р В· Р С—Р С•Р Т‘РЎвЂљР Р†Р ВµРЎР‚Р В¶Р Т‘РЎвЂР Р…Р Р…Р С•Р в„– Р В»Р С‘РЎвЂЎР Р…Р С•РЎРѓРЎвЂљР С‘ (SHA-256 РЎРѓ Р Т‘Р С•Р СР ВµР Р…Р Р…РЎвЂ№Р С РЎР‚Р В°Р В·Р Т‘Р ВµР В»Р С‘РЎвЂљР ВµР В»Р ВµР С): Р С—Р С•РЎРѓР В»Р Вµ Р С—Р ВµРЎР‚Р ВµР В·Р В°Р С—РЎС“РЎРѓР С”Р В° Relay
/// РЎР‚Р ВµР С–РЎС“Р В»РЎРЏРЎвЂљР С•РЎР‚ Р Т‘Р ВµР СР С•Р Р…Р В° РЎС“Р В·Р Р…Р В°РЎвЂРЎвЂљ РЎвЂљР С•РЎвЂљ Р В¶Р Вµ Р В°Р С”Р С”Р В°РЎС“Р Р…РЎвЂљ Р С‘ Р Р…Р Вµ Р С•Р В±Р Р…РЎС“Р В»РЎРЏР ВµРЎвЂљ Р С—Р В°РЎС“Р В·РЎвЂ№ Р С‘ Р В±РЎР‹Р Т‘Р В¶Р ВµРЎвЂљРЎвЂ№. Р РЋР В°Р СР В° Р В»Р С‘РЎвЂЎР Р…Р С•РЎРѓРЎвЂљРЎРЉ Р Р† Р С‘Р Т‘Р ВµР Р…РЎвЂљР С‘РЎвЂћР С‘Р С”Р В°РЎвЂљР С•РЎР‚ Р Р…Р Вµ Р С—Р С•Р С—Р В°Р Т‘Р В°Р ВµРЎвЂљ.
fn stable_account_ref(provider: &str, identity: &str) -> String {
  use sha2::{Digest, Sha256};
  let digest = Sha256::digest(format!("egoist-social:account:v1:{provider}:{identity}").as_bytes());
  let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
  format!("{provider}-{}", &hex[..32])
}

impl Provider {
  fn new() -> Self {
    Self {
      state: "initializing",
      reason: "DOM_ACCOUNT_PROOF_PENDING",
      identity: None,
      account_ref: None,
      epoch: 1,
      salt: uuid::Uuid::new_v4().to_string(),
      document_epoch: 0,
      view_generation: 0,
      navigation_id: 0,
      document_navigation_id: 0,
      navigation_owner: None,
      navigation_observers_ready: false,
      dispatched: None,
      active: None,
      queue: VecDeque::new(),
      last_probe: None,
      probe_failures: 0,
      last_busy: Instant::now(),
      view_closing: false,
    }
  }
  fn epoch_value(&self) -> String {
    format!("{}:{}", self.salt, self.epoch)
  }
  fn binding(&self) -> Option<Value> {
    self
      .account_ref
      .as_ref()
      .map(|account| json!({"accountRef":account,"accountEpoch":self.epoch_value()}))
  }
}

static PROVIDERS: LazyLock<Mutex<HashMap<&'static str, Provider>>> = LazyLock::new(|| {
  Mutex::new(HashMap::from([
    ("x", Provider::new()),
    ("instagram", Provider::new()),
  ]))
});

fn allowed_navigation(provider: &str, url: &Url) -> bool {
  if url.as_str() == "about:blank" {
    return true;
  }
  if !first_party(provider, url) {
    return false;
  }
  if [
    "/i/flow/login",
    "/accounts/login",
    "/challenge",
    "/checkpoint",
  ]
  .iter()
  .any(|path| url.path().starts_with(path))
  {
    return true;
  }
  PROVIDERS
    .lock()
    .ok()
    .and_then(|states| {
      states
        .get(provider)
        .and_then(|state| state.active.as_ref())
        .map(|job| {
          let expected = if job.phase == Phase::Probe {
            home(provider)
          } else {
            job.targets[job.target_index].clone()
          };
          same_source(provider, &expected, url)
        })
    })
    .unwrap_or(false)
}

fn start_navigation(
  state: &mut Provider,
  generation: u64,
  navigation_id: u64,
  canceled: bool,
  redirected: bool,
) -> bool {
  if state.view_generation != generation
    || navigation_id == 0
    || canceled
    || redirected && state.navigation_id != navigation_id
  {
    return false;
  }
  // Redirects share NavigationId; they must not invalidate the same document twice.
  if state.navigation_id != navigation_id {
    state.navigation_id = navigation_id;
    state.navigation_owner = state
      .active
      .as_ref()
      .filter(|job| !job.canceled && !job.closing && Instant::now() < job.expires)
      .map(|job| NavigationOwner {
        id: job.id.clone(),
        nonce: job.nonce.clone(),
        phase: job.phase,
        account_epoch: state.epoch_value(),
        target_index: job.target_index,
        page_index: job.pages_read,
      });
    state.document_navigation_id = 0;
    state.dispatched = None;
  }
  true
}

fn load_document(state: &mut Provider, generation: u64, navigation_id: u64) -> bool {
  if state.view_generation != generation
    || navigation_id == 0
    || state.navigation_id != navigation_id
  {
    return false;
  }
  if state.document_navigation_id != navigation_id {
    state.document_epoch = state.document_epoch.wrapping_add(1);
    state.document_navigation_id = navigation_id;
    state.dispatched = None;
  }
  true
}

fn navigation_job(state: &Provider, generation: u64, navigation_id: u64) -> Option<&Job> {
  if state.view_generation != generation
    || navigation_id == 0
    || state.navigation_id != navigation_id
  {
    return None;
  }
  let owner = state.navigation_owner.as_ref()?;
  let job = state.active.as_ref()?;
  (job.id == owner.id
    && job.nonce == owner.nonce
    && job.phase == owner.phase
    && job.target_index == owner.target_index
    && job.pages_read == owner.page_index
    && state.epoch_value() == owner.account_epoch
    && !job.canceled
    && !job.closing
    && Instant::now() < job.expires)
    .then_some(job)
}

fn document_guard(
  state: &Provider,
  generation: u64,
  navigation_id: u64,
  source: Url,
) -> Option<DocumentGuard> {
  if state.view_generation != generation
    || navigation_id == 0
    || state.navigation_id != navigation_id
    || state.document_navigation_id != navigation_id
  {
    return None;
  }
  let job = navigation_job(state, generation, navigation_id)?;
  Some(DocumentGuard {
    generation,
    navigation_id,
    document_epoch: state.document_epoch,
    request_id: job.id.clone(),
    request_nonce: job.nonce.clone(),
    phase: job.phase,
    account_epoch: state.epoch_value(),
    target_index: job.target_index,
    page_index: job.pages_read,
    source,
  })
}

#[cfg(windows)]
fn install_document_observers(
  view: &Webview,
  provider: &'static str,
  generation: u64,
) -> Result<(), String> {
  use webview2_com::{
    ContentLoadingEventHandler, DOMContentLoadedEventHandler,
    Microsoft::Web::WebView2::Win32::{
      COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED, ICoreWebView2_2,
    },
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
  };
  use windows_core::Interface;
  let (acknowledge, registered) = std::sync::mpsc::sync_channel(1);
  let app = view.app_handle().clone();
  view
    .with_webview(move |platform| {
      let install = || -> windows_core::Result<()> {
        unsafe {
          let core = platform.controller().CoreWebView2()?;
          let mut registration = 0;
          core.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
              let Some(args) = args else {
                return Ok(());
              };
              let mut canceled = false.into();
              args.Cancel(&mut canceled)?;
              let mut redirected = false.into();
              args.IsRedirected(&mut redirected)?;
              let mut navigation_id = 0;
              args.NavigationId(&mut navigation_id)?;
              if let Ok(mut states) = PROVIDERS.lock() {
                if let Some(state) = states.get_mut(provider) {
                  start_navigation(
                    state,
                    generation,
                    navigation_id,
                    canceled.as_bool(),
                    redirected.as_bool(),
                  );
                }
              }
              Ok(())
            })),
            &mut registration,
          )?;
          core.add_ContentLoading(
            &ContentLoadingEventHandler::create(Box::new(move |_, args| {
              let Some(args) = args else {
                return Ok(());
              };
              let mut navigation_id = 0;
              args.NavigationId(&mut navigation_id)?;
              if let Ok(mut states) = PROVIDERS.lock() {
                if let Some(state) = states.get_mut(provider) {
                  load_document(state, generation, navigation_id);
                }
              }
              Ok(())
            })),
            &mut registration,
          )?;
          let dom_app = app.clone();
          core.cast::<ICoreWebView2_2>()?.add_DOMContentLoaded(
            &DOMContentLoadedEventHandler::create(Box::new(move |sender, args| {
              let (Some(sender), Some(args)) = (sender, args) else {
                return Ok(());
              };
              let mut navigation_id = 0;
              args.NavigationId(&mut navigation_id)?;
              let mut source = windows_core::PWSTR::null();
              sender.Source(&mut source)?;
              if let Ok(source) = Url::parse(&webview2_com::take_pwstr(source)) {
                let guard = PROVIDERS.lock().ok().and_then(|states| {
                  document_guard(states.get(provider)?, generation, navigation_id, source)
                });
                if let (Some(guard), Some(view)) = (guard, dom_app.get_webview(label(provider))) {
                  // Only proof begins here. Collection retains the finished-document gate.
                  begin_document(&view, provider, &guard, true);
                }
              }
              Ok(())
            })),
            &mut registration,
          )?;
          core.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
              let (Some(sender), Some(args)) = (sender, args) else {
                return Ok(());
              };
              let mut navigation_id = 0;
              args.NavigationId(&mut navigation_id)?;
              let current = PROVIDERS.lock().ok().is_some_and(|states| {
                states.get(provider).is_some_and(|state| {
                  state.view_generation == generation
                    && navigation_id != 0
                    && state.navigation_id == navigation_id
                })
              });
              if !current {
                return Ok(());
              }
              let mut success = false.into();
              args.IsSuccess(&mut success)?;
              if !success.as_bool() {
                let mut error_status = Default::default();
                args.WebErrorStatus(&mut error_status)?;
                if error_status != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                  let owned = PROVIDERS.lock().ok().and_then(|states| {
                    let state = states.get(provider)?;
                    navigation_job(state, generation, navigation_id)
                      .map(|job| (job.id.clone(), job.nonce.clone()))
                  });
                  if let Some((id, nonce)) = owned {
                    finish_error(&app, provider, &id, &nonce, "RESEARCH_NAVIGATION_FAILED");
                  }
                }
                return Ok(());
              }
              let mut source = windows_core::PWSTR::null();
              sender.Source(&mut source)?;
              if let Ok(source) = Url::parse(&webview2_com::take_pwstr(source)) {
                let guard = PROVIDERS.lock().ok().and_then(|states| {
                  document_guard(states.get(provider)?, generation, navigation_id, source)
                });
                if let (Some(guard), Some(view)) = (guard, app.get_webview(label(provider))) {
                  begin_document(&view, provider, &guard, false);
                }
              }
              Ok(())
            })),
            &mut registration,
          )?;
          Ok(())
        }
      };
      let installed = install().map_err(|_| "RESEARCH_DISPATCH_UNAVAILABLE".to_string());
      if installed.is_ok() {
        if let Ok(mut states) = PROVIDERS.lock() {
          if let Some(state) = states
            .get_mut(provider)
            .filter(|state| state.view_generation == generation)
          {
            state.navigation_observers_ready = true;
          }
        }
      }
      let _ = acknowledge.send(installed);
    })
    .map_err(|_| "RESEARCH_DISPATCH_UNAVAILABLE")?;
  // This runs on the existing bounded navigation worker, never on the main loop.
  registered
    .recv_timeout(Duration::from_secs(2))
    .map_err(|_| "RESEARCH_DISPATCH_UNAVAILABLE".to_string())?
}

fn ensure_view(app: &AppHandle, provider: &'static str, target: &Url) -> Result<bool, String> {
  if app.get_webview(label(provider)).is_some() {
    return Ok(false);
  }
  let window = if let Some(window) = app.get_window(window_label(provider)) {
    window
  } else {
    WindowBuilder::new(app, window_label(provider))
      .title("Relay research")
      .visible(false)
      .focused(false)
      .skip_taskbar(true)
      .decorations(false)
      .inner_size(1280.0, 900.0)
      .build()
      .map_err(|_| "RESEARCH_WINDOW_UNAVAILABLE")?
  };
  let data = crate::fs_guard::get_service_data_directory(app, provider)
    .map_err(|_| "SERVICE_ENVIRONMENT_UNAVAILABLE")?;
  if !data.is_dir() {
    return Err("EXISTING_SERVICE_ENVIRONMENT_REQUIRED".into());
  }
  let generation = {
    let mut states = PROVIDERS
      .lock()
      .map_err(|_| "RESEARCH_DISPATCH_UNAVAILABLE")?;
    let state = states.get_mut(provider).ok_or("UNSUPPORTED_PROVIDER")?;
    state.view_generation = state.view_generation.wrapping_add(1);
    state.last_busy = Instant::now();
    state.navigation_id = 0;
    state.document_navigation_id = 0;
    state.navigation_owner = None;
    state.navigation_observers_ready = false;
    state.dispatched = None;
    state.view_generation
  };
  #[cfg(windows)]
  let _ = target;
  #[cfg(windows)]
  let initial = Url::parse("about:blank").map_err(|_| "RESEARCH_NAVIGATION_FAILED")?;
  #[cfg(not(windows))]
  let initial = target.clone();
  let builder = WebviewBuilder::new(label(provider), WebviewUrl::External(initial))
    .focused(false)
    .data_directory(data)
    .disable_drag_drop_handler()
    .initialization_script(SCRIPT);
  let builder = crate::fs_guard::apply_service_network_profile(builder, provider)
    .on_navigation(move |url| allowed_navigation(provider, url))
    .on_new_window(|_, _| NewWindowResponse::Deny)
    .on_download(|_, _| false)
    .on_page_load(move |view, payload| {
      // Windows dispatch uses SDK callbacks with NavigationId, not a Tauri
      // Finished callback that could belong to an older same-URL document.
      #[cfg(windows)]
      let _ = (view, payload, generation);
      #[cfg(not(windows))]
      {
        let guard = view.url().ok().and_then(|source| {
          let mut states = PROVIDERS.lock().ok()?;
          let state = states.get_mut(provider)?;
          if state.view_generation != generation {
            return None;
          }
          if payload.event() == PageLoadEvent::Started {
            let next = state.navigation_id.wrapping_add(1).max(1);
            start_navigation(state, generation, next, false, false);
            load_document(state, generation, next);
          }
          document_guard(state, generation, state.navigation_id, source)
        });
        if let Some(guard) = guard {
          begin_document(
            &view,
            provider,
            &guard,
            payload.event() == PageLoadEvent::Started,
          );
        }
      }
    });
  let view = window
    .add_child(
      builder,
      LogicalPosition::new(0.0, 0.0),
      LogicalSize::new(1280.0, 900.0),
    )
    .map_err(|_| "SERVICE_ENVIRONMENT_SHARING_UNAVAILABLE")?;
  view.hide().map_err(|_| "RESEARCH_VIEW_HIDE_FAILED")?;
  #[cfg(windows)]
  install_document_observers(&view, provider, generation)?;
  Ok(true)
}

fn prepare_document_envelope(
  state: &mut Provider,
  provider: &'static str,
  actual: &Url,
  guard: &DocumentGuard,
  probe_only: bool,
) -> Option<Value> {
  if state.view_generation != guard.generation
    || state.navigation_id != guard.navigation_id
    || state.document_navigation_id != guard.navigation_id
    || state.document_epoch != guard.document_epoch
    || actual != &guard.source
    || !first_party(provider, actual)
  {
    return None;
  }
  let job = state.active.as_ref()?;
  if job.id != guard.request_id
    || job.nonce != guard.request_nonce
    || job.phase != guard.phase
    || state.epoch_value() != guard.account_epoch
    || job.target_index != guard.target_index
    || job.pages_read != guard.page_index
    || navigation_job(state, guard.generation, guard.navigation_id).is_none()
    || job.canceled
    || job.closing
    || Instant::now() >= job.expires
    || probe_only && job.phase != Phase::Probe
  {
    return None;
  }
  let expected = if job.phase == Phase::Probe {
    home(provider)
  } else {
    job.targets[job.target_index].clone()
  };
  if !same_source(provider, &expected, actual)
    && ![
      "/i/flow/login",
      "/accounts/login",
      "/challenge",
      "/checkpoint",
    ]
    .iter()
    .any(|path| actual.path().starts_with(path))
  {
    return None;
  }
  let dispatch = DocumentDispatch {
    id: job.id.clone(),
    nonce: job.nonce.clone(),
    phase: job.phase,
    document_epoch: state.document_epoch,
  };
  if state.dispatched.as_ref() == Some(&dispatch) {
    return None;
  }
  let mut input = job.input.clone();
  if let Some(map) = input.as_object_mut() {
    map.remove("expectedAccount");
  }
  let envelope = json!({"requestId":job.id,"nonce":job.nonce,"jobId":job.job_id,"provider":provider,
    "operation":job.operation,"phase":if job.phase == Phase::Probe {"probe"} else {"read"},
    "input":input,"target":expected.as_str(),"scope":job.input.get("scope").and_then(Value::as_str).unwrap_or(if job.operation == "discover" {"profiles"} else {"posts"}),"sourceKey":job.source_key,
    "accountEpoch":state.epoch_value(),"targetIndex":job.target_index,"pageIndex":job.pages_read,"documentEpoch":state.document_epoch,
    "limit":job.limit.saturating_sub(job.records.len()).max(1),"mediaFilesRemaining":MAX_MEDIA_FILES.saturating_sub(job.media_files),
    "deadlineMs":job.expires.saturating_duration_since(Instant::now()).as_millis().min(300000) as u64});
  state.dispatched = Some(dispatch);
  Some(envelope)
}

fn begin_document(view: &Webview, provider: &'static str, guard: &DocumentGuard, probe_only: bool) {
  let Ok(actual) = view.url() else {
    return;
  };
  let envelope = PROVIDERS.lock().ok().and_then(|mut states| {
    prepare_document_envelope(
      states.get_mut(provider)?,
      provider,
      &actual,
      guard,
      probe_only,
    )
  });
  let Some(envelope) = envelope else {
    return;
  };
  let expression = format!("window.__egoistSocialResearch?.start({envelope});");
  if view.eval(&expression).is_err() {
    if let (Some(id), Some(nonce)) = (envelope["requestId"].as_str(), envelope["nonce"].as_str()) {
      finish_error(
        view.app_handle(),
        provider,
        id,
        nonce,
        "RESEARCH_SCRIPT_UNAVAILABLE",
      );
    }
  }
}

fn can_navigate_active(provider: &str, id: &str, nonce: &str, target: &Url) -> bool {
  PROVIDERS
    .lock()
    .ok()
    .and_then(|states| {
      states
        .get(provider)
        .and_then(|state| state.active.as_ref())
        .map(|job| {
          job.id == id
            && job.nonce == nonce
            && !job.canceled
            && !job.closing
            && Instant::now() < job.expires
            && if job.phase == Phase::Probe {
              target == &home(provider)
            } else {
              target == &job.targets[job.target_index]
            }
        })
    })
    .unwrap_or(false)
}

fn navigate_active(app: &AppHandle, provider: &'static str) {
  let navigation = PROVIDERS.lock().ok().and_then(|states| {
    states
      .get(provider)
      .and_then(|state| state.active.as_ref())
      .filter(|job| !job.canceled && !job.closing && Instant::now() < job.expires)
      .map(|job| {
        let target = if job.phase == Phase::Probe {
          home(provider)
        } else {
          job.targets[job.target_index].clone()
        };
        (job.id.clone(), job.nonce.clone(), target)
      })
  });
  let Some((id, nonce, target)) = navigation else {
    return;
  };
  let fallback_id = id.clone();
  let fallback_nonce = nonce.clone();
  let cloned = app.clone();
  // WebView2 creation needs the main event loop to remain available
  if std::thread::Builder::new()
    .name(format!("relay-research-navigate-{provider}"))
    .spawn(move || {
      if !can_navigate_active(provider, &id, &nonce, &target) {
        return;
      }
      let created = match ensure_view(&cloned, provider, &target) {
        Ok(created) => created,
        Err(code) => {
          finish_error(&cloned, provider, &id, &nonce, &code);
          return;
        }
      };
      if !can_navigate_active(provider, &id, &nonce, &target) {
        return;
      }
      #[cfg(not(windows))]
      if created {
        return;
      }
      #[cfg(windows)]
      let _ = created;
      if let Some(view) = cloned.get_webview(label(provider)) {
        #[cfg(windows)]
        {
          let state = PROVIDERS.lock().ok().and_then(|states| {
            states
              .get(provider)
              .map(|state| (state.view_generation, state.navigation_observers_ready))
          });
          let Some((generation, ready)) = state else {
            return;
          };
          if !ready {
            if let Err(code) = install_document_observers(&view, provider, generation) {
              finish_error(&cloned, provider, &id, &nonce, &code);
              return;
            }
          }
          if !can_navigate_active(provider, &id, &nonce, &target) {
            return;
          }
        }
        if view.navigate(target).is_err() {
          finish_error(&cloned, provider, &id, &nonce, "RESEARCH_NAVIGATION_FAILED");
        }
      }
    })
    .is_err()
  {
    finish_error(
      app,
      provider,
      &fallback_id,
      &fallback_nonce,
      "RESEARCH_DISPATCH_UNAVAILABLE",
    );
  }
}

static PUMP_TX: std::sync::OnceLock<std::sync::mpsc::Sender<(AppHandle, &'static str)>> = std::sync::OnceLock::new();

fn ensure_pump_worker() {
  let _ = PUMP_TX.get_or_init(|| {
    let (tx, rx) = std::sync::mpsc::channel::<(AppHandle, &'static str)>();
    let _ = std::thread::Builder::new()
      .name("relay-research-pump".into())
      .spawn(move || {
        while let Ok((app, provider)) = rx.recv() {
          pump(&app, provider);
        }
      });
    tx
  });
}

fn schedule_pump(app: &AppHandle, provider: &'static str) {
  if let Some(tx) = PUMP_TX.get() {
    let _ = tx.send((app.clone(), provider));
  }
}

fn pump(app: &AppHandle, provider: &'static str) {
  let (active_id, active_nonce) = {
    let Ok(mut states) = PROVIDERS.lock() else {
      return;
    };
    let Some(state) = states.get_mut(provider) else {
      return;
    };
    if state.active.is_some() || state.view_closing {
      return;
    }
    let Some(job) = state.queue.pop_front() else {
      return;
    };
    let owner = (job.id.clone(), job.nonce.clone());
    // Фоновая проба не считается работой: иначе прогретое окно не закроется по IDLE_CLOSE.
    if !job.probe_only {
      state.last_busy = Instant::now();
    }
    state.active = Some(job);
    owner
  };
  navigate_active(app, provider);
  let app = app.clone();
  std::thread::spawn(move || {
    loop {
      let deadline = PROVIDERS.lock().ok().and_then(|states| {
        states
          .get(provider)
          .and_then(|state| state.active.as_ref())
          .filter(|job| job.id == active_id && job.nonce == active_nonce)
          .map(|job| job.expires)
      });
      let Some(deadline) = deadline else {
        return;
      };
      if Instant::now() >= deadline {
        close_owned(&app, provider, &active_id, &active_nonce, "DEADLINE");
        return;
      }
      std::thread::sleep(Duration::from_millis(100));
    }
  });
}

fn publish_bound(job: &PublishContext, event: &mut Value) -> Result<(), String> {
  let map = event.as_object_mut().ok_or("INVALID_EVENT")?;
  map.remove("pageUrl");
  map.remove("documentEpoch");
  map.remove("identityProof");
  map.remove("identity");
  if let Some(binding) = &job.binding {
    map.insert("accountRef".into(), binding["accountRef"].clone());
    map.insert("accountEpoch".into(), binding["accountEpoch"].clone());
  }
  crate::research::spool::publish_event(&job.id, &job.nonce, event.clone())
}



fn owns_active(provider: &str, id: &str, nonce: &str) -> bool {
  PROVIDERS
    .lock()
    .ok()
    .and_then(|states| {
      states
        .get(provider)
        .and_then(|state| state.active.as_ref())
        .map(|job| job.id == id && job.nonce == nonce)
    })
    .unwrap_or(false)
}


fn finish_error(app: &AppHandle, provider: &'static str, id: &str, nonce: &str, code: &str) {
  let job = PROVIDERS.lock().ok().and_then(|mut states| {
    let state = states.get_mut(provider)?;
    if state
      .active
      .as_ref()
      .is_none_or(|job| job.id != id || job.nonce != nonce)
    {
      return None;
    }
    if code == "STALE_ACCOUNT" {
      state.epoch = state.epoch.wrapping_add(1);
      state.identity = None;
      state.account_ref = None;
      state.last_probe = None;
      state.state = "initializing";
      state.reason = "DOM_ACCOUNT_PROOF_PENDING";
    }
    if !state.active.as_ref().is_some_and(|job| job.probe_only) {
      state.last_busy = Instant::now();
    }
    state.active.take()
  });
  if let Some(job) = job {
    if job.probe_only {
      if let Ok(mut states) = PROVIDERS.lock() {
        if let Some(state) = states.get_mut(provider) {
          if state.state == "initializing" {
            state.state = "unavailable";
            state.reason = probe_failure_reason(code);
            log::warn!(
              "[EgoistRelay] Research probe unavailable: {provider} {}",
              state.reason
            );
          }
          state.last_probe = Some(Instant::now());
          state.probe_failures = state.probe_failures.saturating_add(1);
        }
      }
    }
    if !job.probe_only {
      let stable = if code.len() <= 80 && code.bytes().all(|c| c.is_ascii_uppercase() || c == b'_')
      {
        code
      } else {
        "RESEARCH_FAILED"
      };
      let _ = publish_bound(
        &PublishContext::from(&job),
        &mut json!({"kind":"error","code":stable,"reason":stable}),
      );
    }
    schedule_pump(app, provider);
  }
}

fn close_owned(app: &AppHandle, provider: &'static str, id: &str, nonce: &str, code: &str) {
  let acquired = PROVIDERS
    .lock()
    .ok()
    .and_then(|mut states| {
      let job = states.get_mut(provider)?.active.as_mut()?;
      if job.id != id || job.nonce != nonce || job.closing {
        return None;
      }
      job.closing = true;
      job.canceled = true;
      Some(())
    })
    .is_some();
  if !acquired {
    return;
  }
  let id = id.to_string();
  let nonce = nonce.to_string();
  let code = code.to_string();
  let fallback_id = id.clone();
  let fallback_nonce = nonce.clone();
  let app_clone = app.clone();
  let scheduled = app.run_on_main_thread(move || {
    if !owns_active(provider, &id, &nonce) {
      return;
    }
    let close_requested = app_clone
      .get_webview(label(provider))
      .is_none_or(|view| view.close().is_ok());
    if !close_requested {
      if let Ok(mut states) = PROVIDERS.lock() {
        if let Some(state) = states.get_mut(provider).filter(|state| {
          state
            .active
            .as_ref()
            .is_some_and(|job| job.id == id && job.nonce == nonce)
        }) {
          state.state = "unavailable";
          state.reason = "RESEARCH_CANCEL_SETTLEMENT_UNCONFIRMED";
        }
      }
    }
    std::thread::spawn(move || {
      loop {
        let owned = PROVIDERS
          .lock()
          .ok()
          .and_then(|states| {
            states
              .get(provider)?
              .active
              .as_ref()
              .filter(|job| job.id == id && job.nonce == nonce)
              .map(|_| ())
          })
          .is_some();
        if !owned {
          return;
        }
        if app_clone.get_webview(label(provider)).is_none() {
          if let Ok(mut states) = PROVIDERS.lock() {
            if let Some(state) = states.get_mut(provider).filter(|state| {
              state
                .active
                .as_ref()
                .is_some_and(|job| job.id == id && job.nonce == nonce)
            }) {
              state.last_probe = None;
              state.state = "initializing";
              state.reason = "DOM_ACCOUNT_PROOF_PENDING";
            }
          }
          finish_error(&app_clone, provider, &id, &nonce, &code);
          return;
        }
        std::thread::sleep(Duration::from_millis(100));
      }
    });
  });
  if scheduled.is_err() {
    if let Ok(mut states) = PROVIDERS.lock() {
      if let Some(job) = states
        .get_mut(provider)
        .and_then(|state| state.active.as_mut())
        .filter(|job| job.id == fallback_id && job.nonce == fallback_nonce)
      {
        job.closing = false;
      }
    }
  }
}

pub(crate) fn dispatch(
  app: &AppHandle,
  request_id: &str,
  nonce: &str,
  provider: &str,
  operation: &str,
  input: Value,
  job_id: &str,
  deadline_ms: u64,
) -> Result<(), String> {
  let provider = provider_name(provider)?;
  if input.get("expectedAccount").is_none() {
    return Err("EXPECTED_ACCOUNT_REQUIRED".into());
  }
  if let Ok(mut slot) = SOCIAL_APP.lock() {
    *slot = Some(app.clone());
  }
  ensure_pump_worker();
  start_idle_watchdog();
  let job = build_job(
    provider,
    request_id,
    nonce,
    operation,
    input,
    job_id,
    deadline_ms,
  )?;
  {
    let mut states = PROVIDERS.lock().map_err(|_| "SOCIAL_STATE_UNAVAILABLE")?;
    let state = states.get_mut(provider).ok_or("UNSUPPORTED_PROVIDER")?;
    if state.queue.len() >= 64 {
      return Err("PROVIDER_QUEUE_FULL".into());
    }
    if state
      .active
      .as_ref()
      .is_some_and(|job| job.id == request_id)
      || state.queue.iter().any(|job| job.id == request_id)
    {
      return Err("DUPLICATE_REQUEST".into());
    }
    state.queue.push_back(job);
  }
  ensure_pump_worker();
  pump(app, provider);
  Ok(())
}

pub(crate) fn cancel(request_id: &str, nonce: &str) {
  let mut close = Vec::new();
  let mut queued = Vec::new();
  if let Ok(mut states) = PROVIDERS.lock() {
    for (name, state) in states.iter_mut() {
      if let Some(index) = state
        .queue
        .iter()
        .position(|job| job.id == request_id && job.nonce == nonce)
      {
        if let Some(job) = state.queue.remove(index) {
          queued.push(PublishContext::from(&job));
        }
      }
      if let Some(job) = state
        .active
        .as_mut()
        .filter(|job| job.id == request_id && job.nonce == nonce)
      {
        job.canceled = true;
        close.push((*name, job.id.clone(), job.nonce.clone()));
      }
    }
  }
  for job in queued {
    let _ = publish_bound(
      &job,
      &mut json!({"kind":"error","code":"CANCELLED","reason":"CANCELLED"}),
    );
  }
  for (provider, id, nonce) in close {
    if let Some(app) = SOCIAL_APP.lock().ok().and_then(|app| app.clone()) {
      close_owned(&app, provider, &id, &nonce, "CANCELLED");
    }
  }
}

static SOCIAL_APP: LazyLock<Mutex<Option<AppHandle>>> = LazyLock::new(|| Mutex::new(None));

/// Простой скрытого research-окна, после которого оно закрывается.
/// Р СњР Вµ РЎвЂЎР В°РЎвЂ°Р Вµ РЎР‚Р В°Р В·Р В° Р Р† РЎРЊРЎвЂљР С• Р Р†РЎР‚Р ВµР СРЎРЏ `status` Р Т‘Р ВµР В»Р В°Р ВµРЎвЂљ Р С—РЎР‚Р С•Р В±Р Р…РЎС“РЎР‹ Р Р…Р В°Р Р†Р С‘Р С–Р В°РЎвЂ Р С‘РЎР‹.
const IDLE_TICK: Duration = Duration::from_secs(30);

/// Повтор пробы после неудачи, когда окна нет: не чаще, чтобы не долбить сайт.
/// Потолок экспоненциального backoff повторов прогрева.





/// Р С›РЎРѓР Р…Р С•Р Р†Р Р…Р С•Р Вµ Р С•Р С”Р Р…Р С• РЎРѓР ВµРЎР‚Р Р†Р С‘РЎРѓР В° РЎРѓР С•Р С•Р В±РЎвЂ°Р С‘Р В»Р С• `ready` (Р Р†Р В»Р В°Р Т‘Р ВµР В»Р ВµРЎвЂ  Р Р†Р С•РЎв‚¬РЎвЂР В»): РЎРѓР Р…РЎРЏРЎвЂљРЎРЉ Р В±Р В»Р С•Р С” Р С—РЎР‚Р С•Р С–РЎР‚Р ВµР Р†Р В°, РЎвЂЎРЎвЂљР С•Р В±РЎвЂ№
/// Р В±Р В»Р С‘Р В¶Р В°Р в„–РЎв‚¬Р С‘Р в„– `status()` РЎРѓР Т‘Р ВµР В»Р В°Р В» Р С•Р Т‘Р Р…РЎС“ Р С—РЎР‚Р С•Р В±РЎС“. Р С™Р С•РЎР‚Р С•РЎвЂљР С”Р В°РЎРЏ Р В±Р В»Р С•Р С”Р С‘РЎР‚Р С•Р Р†Р С”Р В° PROVIDERS, Р В±Р ВµР В· РЎР‚Р В°Р В±Р С•РЎвЂљРЎвЂ№ РЎРѓ Р С•Р С”Р Р…Р В°Р СР С‘.
pub(crate) fn service_ready(provider: &str) {
  let Ok(mut states) = PROVIDERS.lock() else {
    return;
  };
  let Some(state) = states.get_mut(provider) else {
    return;
  };
  apply_service_ready(state);
}

/// Р РЋР Р…Р С‘Р СР В°Р ВµРЎвЂљ Р В±Р В»Р С•Р С” Р С—РЎР‚Р С•Р С–РЎР‚Р ВµР Р†Р В° РЎвЂљР С•Р В»РЎРЉР С”Р С• Р С—РЎР‚Р С‘ РЎР‚Р ВµР В°Р В»РЎРЉР Р…Р С•Р С Р Р†РЎвЂ№РЎвЂ¦Р С•Р Т‘Р Вµ Р С‘Р В· Р В±Р В»Р С•Р С”Р В° Р Р†Р В»Р В°Р Т‘Р ВµР В»РЎРЉРЎвЂ Р В°. Р СџР С•Р Р†РЎвЂљР С•РЎР‚Р Р…РЎвЂ№Р Вµ `loading РІвЂ вЂ™ ready`
/// основного окна в других состояниях не обнуляют backoff проб (иначе проба шла бы на каждый переход).
fn apply_service_ready(state: &mut Provider) {
  if service_ready_reinit(state.state, state.reason, state.active.is_some()) {
    state.probe_failures = 0;
    state.last_probe = None;
    state.state = "initializing";
    state.reason = "DOM_ACCOUNT_PROOF_PENDING";
  }
}


fn start_idle_watchdog() {
  static STARTED: std::sync::Once = std::sync::Once::new();
  STARTED.call_once(|| {
    let _ = std::thread::Builder::new()
      .name("relay-research-idle".into())
      .spawn(|| {
        loop {
          std::thread::sleep(IDLE_TICK);
          let Some(app) = SOCIAL_APP.lock().ok().and_then(|app| app.clone()) else {
            continue;
          };
          for provider in ["x", "instagram"] {
            close_if_idle(&app, provider);
          }
        }
      });
  });
}

fn close_if_idle(app: &AppHandle, provider: &'static str) {
  let due = PROVIDERS.lock().ok().is_some_and(|mut states| {
    let Some(state) = states.get_mut(provider) else {
      return false;
    };
    // Работа владельца продлевает окно, фоновая проба прогрева — нет.
    let user_work = state.active.as_ref().is_some_and(|job| !job.probe_only)
      || state.queue.iter().any(|job| !job.probe_only);
    if user_work {
      state.last_busy = Instant::now();
      return false;
    }
    if state.active.is_some() || !state.queue.is_empty() {
      return false;
    }
    if !idle_close_due(
      state.active.is_some(),
      state.queue.len(),
      state.view_closing,
      state.last_busy.elapsed(),
    ) {
      return false;
    }
    if app.get_webview(label(provider)).is_none() && app.get_window(window_label(provider)).is_none()
    {
      return false;
    }
    // pump Р Р…Р Вµ Р В±Р ВµРЎР‚РЎвЂРЎвЂљ Р В·Р В°Р Т‘Р В°РЎвЂЎР С‘, Р С—Р С•Р С”Р В° Р С•Р С”Р Р…Р С• Р В·Р В°Р С”РЎР‚РЎвЂ№Р Р†Р В°Р ВµРЎвЂљРЎРѓРЎРЏ: Р Р…Р С•Р Р†Р В°РЎРЏ Р В·Р В°Р Т‘Р В°РЎвЂЎР В° Р В¶Р Т‘РЎвЂРЎвЂљ Р Р† Р С•РЎвЂЎР ВµРЎР‚Р ВµР Т‘Р С‘.
    state.view_closing = true;
    true
  });
  if !due {
    return;
  }
  let handle = app.clone();
  let scheduled = app.run_on_main_thread(move || {
    if let Some(view) = handle.get_webview(label(provider)) {
      let _ = view.close();
    }
    if let Some(window) = handle.get_window(window_label(provider)) {
      let _ = window.close();
    }
    if let Ok(mut states) = PROVIDERS.lock() {
      if let Some(state) = states.get_mut(provider) {
        // Колбэки закрытого окна больше не должны попадать в новое.
        state.view_generation = state.view_generation.wrapping_add(1);
        state.navigation_id = 0;
        state.document_navigation_id = 0;
        state.navigation_owner = None;
        state.navigation_observers_ready = false;
        state.dispatched = None;
        state.view_closing = false;
        state.last_busy = Instant::now();
      }
    }
    // Р вЂ”Р В°Р Т‘Р В°РЎвЂЎР В°, Р С—РЎР‚Р С‘РЎв‚¬Р ВµР Т‘РЎв‚¬Р В°РЎРЏ Р Р†Р С• Р Р†РЎР‚Р ВµР СРЎРЏ Р В·Р В°Р С”РЎР‚РЎвЂ№РЎвЂљР С‘РЎРЏ, РЎРѓР С•Р В·Р Т‘Р В°РЎРѓРЎвЂљ Р С•Р С”Р Р…Р С• Р В·Р В°Р Р…Р С•Р Р†Р С• РЎвЂЎР ВµРЎР‚Р ВµР В· ensure_view.
    schedule_pump(&handle, provider);
  });
  if scheduled.is_err() {
    if let Ok(mut states) = PROVIDERS.lock() {
      if let Some(state) = states.get_mut(provider) {
        state.view_closing = false;
      }
    }
  }
}

pub(crate) fn status(app: &AppHandle) -> Vec<Value> {
  ensure_pump_worker();
  if let Ok(mut slot) = SOCIAL_APP.lock() {
    *slot = Some(app.clone());
  }
  start_idle_watchdog();
  let mut warmups = Vec::new();
  let mut result = Vec::new();
  if let Ok(mut states) = PROVIDERS.lock() {
    for provider in ["x", "instagram"] {
      let Some(state) = states.get_mut(provider) else {
        continue;
      };
      let view_exists = !state.view_closing
        && (app.get_webview(label(provider)).is_some() || app.get_window(window_label(provider)).is_some());
      if probe_due(
        view_exists,
        state.active.is_some(),
        state.queue.len(),
        state.last_probe.map(|time| time.elapsed()),
        state.state == "ready",
        owner_action_required(state.state, state.reason),
        state.probe_failures,
      ) {
        let mut job = build_job(
          provider,
          &format!("probe-{}", uuid::Uuid::new_v4()),
          &uuid::Uuid::new_v4().to_string(),
          "profile",
          json!({"channel":"relay_probe","limit":1}),
          "probe",
          20000,
        )
        .expect("fixed probe input");
        job.probe_only = true;
        state.queue.push_front(job);
        state.state = "initializing";
        state.reason = "DOM_ACCOUNT_PROOF_PENDING";
        warmups.push(provider);
      }
      let operations = if provider == "x" {
        OPERATIONS_X
      } else {
        OPERATIONS_IG
      };
      let mut entry = json!({"provider":provider,"state":state.state,"reason":state.reason,"operations":operations,
        "limitations":if provider == "x" {"DOM-only bounded reads; exact requested threads"} else {"Exact profile/tag search; no global keyword search; DOM-only bounded reads"}});
      if state.active.as_ref().is_some_and(|job| !job.probe_only) {
        entry["state"] = json!("unavailable");
        entry["reason"] = json!("PROVIDER_BUSY");
      }
      if let Some(binding) = state.binding() {
        entry["accountRef"] = binding["accountRef"].clone();
        entry["accountEpoch"] = binding["accountEpoch"].clone();
      }
      result.push(entry);
    }
  }
  for provider in warmups {
    pump(app, provider);
  }
  result
}





fn validate_data_event(provider: &str, job: &mut Job, event: &Value) -> Result<(), String> {
  match event.get("kind").and_then(Value::as_str) {
    Some("records") => {
      let records = event
        .get("records")
        .and_then(Value::as_array)
        .filter(|records| !records.is_empty() && records.len() <= 100)
        .ok_or("INVALID_RECORDS")?;
      for record in records {
        if record.get("schemaVersion").and_then(Value::as_u64) != Some(1) {
          return Err("INVALID_RECORDS".into());
        }
        let id = record
          .get("id")
          .and_then(Value::as_str)
          .filter(|id| !id.is_empty() && id.len() <= 4096)
          .ok_or("INVALID_RECORDS")?;
        let record_type = record
          .get("type")
          .and_then(Value::as_str)
          .filter(|kind| ["post", "reel", "profile", "article", "message"].contains(kind))
          .ok_or("INVALID_RECORDS")?;
        let key = format!("{record_type}:{id}");
        let source = record
          .get("source")
          .and_then(Value::as_str)
          .ok_or("INVALID_RECORDS")?;
        let source_url = Url::parse(source).map_err(|_| "INVALID_RECORDS")?;
        if source.len() > 2048
          || !first_party(provider, &source_url)
          || record
            .get("provider")
            .is_some_and(|v| v.as_str() != Some(provider))
        {
          return Err("INVALID_RECORDS".into());
        }
        if provider == "instagram"
          && ["read", "download"].contains(&job.operation.as_str())
          && ["post", "reel"].contains(&record_type)
          && !same_source(provider, &job.targets[job.target_index], &source_url)
        {
          return Err("INVALID_RECORDS".into());
        }
        // Optional provenance is bound to the already verified actual WebView event
        // and exact selected request target, not merely to an equivalent URL alias.
        if let Some(context) = record.get("sourceContext") {
          let page = context.get("pageUrl").and_then(Value::as_str);
          if !context.is_object()
            || page.is_none()
            || page != event.get("pageUrl").and_then(Value::as_str)
            || context.get("requestedSource").and_then(Value::as_str)
              != Some(job.targets[job.target_index].as_str())
            || context.get("collection").and_then(Value::as_str) != Some("visible_dom")
          {
            return Err("INVALID_RECORDS".into());
          }
        }
        if let Some(metadata) = record.get("pageMetadata") {
          let context = record.get("sourceContext").ok_or("INVALID_RECORDS")?;
          if !metadata.is_object()
            || metadata.get("sourceUrl") != context.get("pageUrl")
            || metadata
              .get("descriptionField")
              .is_some_and(|field| field.as_str() != Some("description"))
          {
            return Err("INVALID_RECORDS".into());
          }
        }
        job.cursor_anchors.insert(if record_type == "message" {
          id.to_string()
        } else {
          source.to_string()
        });
        if !job.records.contains(&key) && job.records.len() >= job.limit {
          return Err("RECORD_LIMIT".into());
        }
        if let Some(part) = record.get("textPart") {
          let index = part
            .get("index")
            .and_then(Value::as_u64)
            .ok_or("INVALID_TEXT_PART")?;
          let text = part
            .get("text")
            .and_then(Value::as_str)
            .ok_or("INVALID_TEXT_PART")?;
          let final_part = part
            .get("final")
            .and_then(Value::as_bool)
            .ok_or("INVALID_TEXT_PART")?;
          let previous = job.text_parts.entry(key.clone()).or_default();
          if previous.final_part || previous.next != index || text.len() > 60000 {
            return Err("INVALID_TEXT_PART".into());
          }
          if let Some(fields) = record.get("textFields") {
            if index != 0 {
              return Err("INVALID_TEXT_FIELDS".into());
            }
            previous.fields = Some(text_field_ranges(fields)?);
          }
          let bytes = previous.bytes + text.len();
          if bytes > 4 * 1024 * 1024 {
            return Err("TEXT_LIMIT".into());
          }
          previous.utf16 = if let Some(ranges) = &previous.fields {
            validate_text_ranges(ranges, text, previous.utf16, final_part)?
          } else {
            previous.utf16 + text.encode_utf16().count()
          };
          previous.next = index + 1;
          previous.final_part = final_part;
          previous.bytes = bytes;
        } else if let Some(fields) = record.get("textFields") {
          let text = record
            .get("text")
            .and_then(Value::as_str)
            .ok_or("INVALID_TEXT_FIELDS")?;
          if text.len() > 4 * 1024 * 1024 {
            return Err("TEXT_LIMIT".into());
          }
          validate_text_ranges(&text_field_ranges(fields)?, text, 0, true)?;
        }
        job.records.insert(key);
        if let Some(media) = record.get("media").and_then(Value::as_array) {
          if media.len() > 100 {
            return Err("INVALID_MEDIA_DESCRIPTOR".into());
          }
          for item in media {
            if let Some(source) = item
              .get("sourceUrl")
              .and_then(Value::as_str)
              .filter(|source| media_allowed(provider, source))
            {
              if job.observed_media.len() >= 10000 {
                return Err("MEDIA_DESCRIPTOR_LIMIT".into());
              }
              job.observed_media.insert(source.to_string());
            }
          }
        }
      }
    }
    Some("media_open") => {
      let id = event
        .get("mediaId")
        .and_then(Value::as_str)
        .filter(|value| value.len() <= 256)
        .ok_or("INVALID_MEDIA")?;
      let source = event
        .get("sourceUrl")
        .and_then(Value::as_str)
        .ok_or("INVALID_MEDIA")?;
      let declared = event
        .get("declaredBytes")
        .and_then(Value::as_u64)
        .filter(|v| *v > 0 && *v <= MAX_FILE)
        .ok_or("MEDIA_SIZE_LIMIT")?;
      let mime = event
        .get("mimeType")
        .and_then(Value::as_str)
        .ok_or("INVALID_MEDIA")?;
      let file = event
        .get("fileName")
        .and_then(Value::as_str)
        .ok_or("INVALID_MEDIA")?;
      if !job.observed_media.contains(source)
        || !media_allowed(provider, source)
        || job.open_media.contains_key(id)
        || job.media_files >= MAX_MEDIA_FILES
        || job.media_bytes + declared > MAX_MEDIA
        || ![
          "image/jpeg",
          "image/png",
          "image/webp",
          "image/gif",
          "image/avif",
          "video/mp4",
          "video/webm",
          "audio/mpeg",
          "audio/mp4",
        ]
        .contains(&mime)
        || file.len() > 64
        || file.contains("..")
        || !file.starts_with("media-")
        || !file
          .bytes()
          .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'.')
      {
        return Err("INVALID_MEDIA".into());
      }
      job.open_media.insert(
        id.into(),
        Media {
          declared,
          received: 0,
          sequence: 0,
        },
      );
      job.media_files += 1;
    }
    Some("media_chunk") => {
      let id = event
        .get("mediaId")
        .and_then(Value::as_str)
        .ok_or("INVALID_MEDIA")?;
      let media = job.open_media.get_mut(id).ok_or("INVALID_MEDIA")?;
      let sequence = event
        .get("sequence")
        .and_then(Value::as_u64)
        .ok_or("INVALID_MEDIA_CHUNK")?;
      let bytes = decoded_size(
        event
          .get("base64")
          .and_then(Value::as_str)
          .ok_or("INVALID_MEDIA_CHUNK")?,
      )?;
      if sequence != media.sequence
        || bytes > 49152
        || media.received + bytes > media.declared
        || job.media_bytes + bytes > MAX_MEDIA
      {
        return Err("INVALID_MEDIA_CHUNK".into());
      }
      media.received += bytes;
      media.sequence += 1;
      job.media_bytes += bytes;
    }
    Some("media_close") => {
      let id = event
        .get("mediaId")
        .and_then(Value::as_str)
        .ok_or("INVALID_MEDIA")?;
      let media = job.open_media.remove(id).ok_or("INVALID_MEDIA")?;
      if media.received != media.declared
        || event.get("totalBytes").and_then(Value::as_u64) != Some(media.received)
      {
        return Err("MEDIA_SIZE_CHANGED".into());
      }
    }
    _ => return Err("INVALID_EVENT".into()),
  }
  Ok(())
}

#[tauri::command]
pub async fn relay_research_social_reply(
  webview: Webview,
  request_id: String,
  nonce: String,
  event: Value,
) -> Result<(), String> {
  tauri::async_runtime::spawn_blocking(move || {
    handle_social_reply(webview, request_id, nonce, event)
  })
  .await
  .map_err(|_| "RESEARCH_DISPATCH_UNAVAILABLE".to_string())?
}

fn handle_social_reply(
  webview: Webview,
  request_id: String,
  nonce: String,
  mut event: Value,
) -> Result<(), String> {
  let provider = match webview.label() {
    "relay-research-x" => "x",
    "relay-research-instagram" => "instagram",
    _ => return Err("UNTRUSTED_RESEARCH_VIEW".into()),
  };
  if serde_json::to_vec(&event)
    .map_err(|_| "INVALID_EVENT")?
    .len()
    > MAX_FRAME
  {
    return Err("FRAME_TOO_LARGE".into());
  }
  let actual = webview.url().map_err(|_| "UNTRUSTED_ORIGIN")?;
  let page = Url::parse(
    event
      .get("pageUrl")
      .and_then(Value::as_str)
      .ok_or("UNTRUSTED_ORIGIN")?,
  )
  .map_err(|_| "UNTRUSTED_ORIGIN")?;
  if !first_party(provider, &actual) || actual.as_str() != page.as_str() {
    return Err("UNTRUSTED_ORIGIN".into());
  }
  let app = webview.app_handle().clone();
  let kind = event
    .get("kind")
    .and_then(Value::as_str)
    .ok_or("INVALID_EVENT")?
    .to_string();
  let mut to_publish: Vec<(PublishContext, Value)> = Vec::new();
  let mut navigate = false;
  let mut finished = false;
  let mut failure_code = None;
  {
    let mut states = PROVIDERS.lock().map_err(|_| "SOCIAL_STATE_UNAVAILABLE")?;
    let state = states.get_mut(provider).ok_or("UNSUPPORTED_PROVIDER")?;
    let job = state.active.as_mut().ok_or("STALE_REQUEST")?;
    if job.id != request_id
      || job.nonce != nonce
      || event.get("documentEpoch").and_then(Value::as_u64) != Some(state.document_epoch)
    {
      return Err("STALE_REQUEST".into());
    }
    if job.canceled {
      if kind == "error" {
        drop(states);
        finish_error(&app, provider, &request_id, &nonce, "CANCELLED");
        return Ok(());
      }
      return Err("CANCEL_PENDING_SETTLEMENT".into());
    }
    if Instant::now() >= job.expires {
      return Err("DEADLINE".into());
    }
    let expected = if job.phase == Phase::Probe {
      home(provider)
    } else {
      job.targets[job.target_index].clone()
    };
    let account_epoch = format!("{}:{}", state.salt, state.epoch);
    if kind == "auth" {
      let authentication = event
        .get("state")
        .and_then(Value::as_str)
        .ok_or("INVALID_AUTH_PROOF")?;
      if authentication != "ready" {
        state.state = match authentication {
          "auth_required" => "auth_required",
          "challenge_required" => "challenge_required",
          _ => "unavailable",
        };
        state.reason = match authentication {
          "auth_required" => "SESSION_NOT_AVAILABLE_IN_RESEARCH_VIEW",
          "challenge_required" => "CHALLENGE_REQUIRED",
          _ => match event.get("reason").and_then(Value::as_str) {
            Some("DOM_ACCOUNT_INBOX_NAV_UNAVAILABLE") => "DOM_ACCOUNT_INBOX_NAV_UNAVAILABLE",
            Some("DOM_ACCOUNT_PROFILE_NAV_UNAVAILABLE") => "DOM_ACCOUNT_PROFILE_NAV_UNAVAILABLE",
            Some("DOM_ACCOUNT_IDENTITY_AMBIGUOUS") => "DOM_ACCOUNT_IDENTITY_AMBIGUOUS",
            _ => "DOM_ACCOUNT_PROOF_UNAVAILABLE",
          },
        };
        state.epoch = state.epoch.wrapping_add(1);
        state.identity = None;
        state.account_ref = None;
        failure_code = Some(state.reason.to_string());
      } else if !same_source(provider, &expected, &actual) {
        failure_code = Some("SOURCE_CHANGED".into());
      } else {
        let identity = event
          .get("identity")
          .and_then(Value::as_str)
          .filter(|v| {
            v.strip_prefix(&format!("{provider}:"))
              .is_some_and(|handle| handle_valid(provider, handle))
          })
          .ok_or("INVALID_AUTH_PROOF")?
          .to_string();
        let changed = state
          .identity
          .as_ref()
          .is_some_and(|previous| previous != &identity);
        if changed {
          state.epoch = state.epoch.wrapping_add(1);
          state.account_ref = None;
        }
        state.identity = Some(identity);
        if state.account_ref.is_none() {
          state.account_ref = state.identity.as_deref().map(|value| stable_account_ref(provider, value));
        }
        state.state = "ready";
        state.reason = "DOM_ACCOUNT_CONFIRMED";
        state.last_probe = Some(Instant::now());
        state.probe_failures = 0;
        let binding = json!({"accountRef":state.account_ref,"accountEpoch":format!("{}:{}", state.salt, state.epoch)});
        if job.expected_account.as_ref().is_some_and(|expected| {
          expected.get("accountRef") != binding.get("accountRef")
            || expected.get("accountEpoch") != binding.get("accountEpoch")
        }) || changed && !job.probe_only
        {
          failure_code = Some("STALE_ACCOUNT".into());
        } else if job
          .cursor
          .as_ref()
          .is_some_and(|cursor| cursor.get("accountEpoch") != binding.get("accountEpoch"))
        {
          failure_code = Some("STALE_ACCOUNT".into());
        } else if job.probe_only {
          finished = true;
        } else if job.phase == Phase::Probe {
          job.binding = Some(binding.clone());
          job.phase = Phase::Read;
          let operations = if provider == "x" {
            OPERATIONS_X
          } else {
            OPERATIONS_IG
          };
          to_publish.push((PublishContext::from(&*job), json!({"kind":"status","providers":[{"provider":provider,"state":"ready","reason":"DOM_ACCOUNT_CONFIRMED",
            "operations":operations,"accountRef":binding["accountRef"],"accountEpoch":binding["accountEpoch"]}]})));
          to_publish.push((PublishContext::from(&*job), json!({"kind":"scope"})));
          navigate = true;
        } else if job.binding.as_ref() != Some(&binding) {
          failure_code = Some("STALE_ACCOUNT".into());
        }
      }
    } else if kind == "error" && job.phase == Phase::Probe {
      failure_code = Some(page_error(&event).to_string());
    } else {
      if job.phase != Phase::Read
        || job.binding.is_none()
        || !same_source(provider, &expected, &actual)
        || event.get("identityProof").and_then(Value::as_str) != state.identity.as_deref()
        || job
          .binding
          .as_ref()
          .and_then(|value| value.get("accountEpoch"))
          .and_then(Value::as_str)
          != Some(account_epoch.as_str())
      {
        failure_code = Some("STALE_ACCOUNT".into());
      } else if kind == "error" {
        failure_code = Some(page_error(&event).to_string());
      } else if kind == "page_done" {
        if !job.open_media.is_empty()
          || job.text_parts.values().any(|part| !part.final_part)
          || event.get("accessible").and_then(Value::as_bool) != Some(true)
          || event.get("count").and_then(Value::as_u64)
            != Some(job.records.len().saturating_sub(job.page_start_count) as u64)
        {
          failure_code = Some("INCOMPLETE_SOURCE_READ".into());
        } else {
          job.pages_read += 1;
          job.sources_read.insert(job.target_index);
          if let Some(unresolved) = event
            .get("coverage")
            .and_then(|v| v.get("unresolved"))
            .and_then(Value::as_array)
          {
            for gap in unresolved.iter().take(100) {
              if let Some(value) = gap.as_str().filter(|v| {
                !v.is_empty()
                  && v.len() <= 128
                  && v
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
              }) {
                job.gaps.insert(value.into());
              }
            }
          }
          job.partial |= event
            .get("partial")
            .and_then(Value::as_bool)
            .unwrap_or(true);
          job.next_cursor = event
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|value| value.len() <= 4096)
            .map(str::to_string);
          if job.next_cursor.is_some()
            && job.records.len() < job.limit
            && job.records.len() > job.page_start_count
          {
            let cursor = job.next_cursor.as_ref().expect("continuation checked");
            let value: Value = serde_json::from_str(cursor).map_err(|_| "INVALID_CURSOR")?;
            let anchor = value
              .get("anchor")
              .and_then(Value::as_str)
              .ok_or("INVALID_CURSOR")?;
            let old_offset = job
              .cursor
              .as_ref()
              .and_then(|v| v.get("offset"))
              .and_then(Value::as_u64)
              .unwrap_or(0);
            if value.get("schemaVersion").and_then(Value::as_u64) != Some(1)
              || value.get("provider").and_then(Value::as_str) != Some(provider)
              || value.get("operation").and_then(Value::as_str) != Some(job.operation.as_str())
              || value.get("sourceKey").and_then(Value::as_str) != Some(job.source_key.as_str())
              || value.get("accountEpoch").and_then(Value::as_str) != Some(account_epoch.as_str())
              || value.get("targetIndex").and_then(Value::as_u64) != Some(job.target_index as u64)
              || !job.cursor_anchors.contains(anchor)
              || value.get("offset").and_then(Value::as_u64)
                != Some(old_offset + (job.records.len() - job.page_start_count) as u64)
            {
              failure_code = Some("CURSOR_SOURCE_MISMATCH".into());
            } else {
              job.input["cursor"] = json!(cursor);
              job.cursor = Some(value);
              job.page_start_count = job.records.len();
              navigate = true;
            }
          } else if job.target_index + 1 < job.targets.len() && job.records.len() < job.limit {
            job.target_index += 1;
            job.page_start_count = job.records.len();
            job.input.as_object_mut().map(|map| map.remove("cursor"));
            job.cursor = None;
            navigate = true;
          } else {
            if job.target_index + 1 < job.targets.len() {
              job.partial = true;
              job.next_cursor = Some(json!({"schemaVersion":1,"provider":provider,"operation":job.operation,
                "sourceKey":job.source_key,"accountEpoch":account_epoch,"targetIndex":job.target_index+1}).to_string());
            }
            let no_progress = job.records.is_empty()
              && valid_no_progress_cursor(
                provider,
                &job.operation,
                &job.source_key,
                &account_epoch,
                job.target_index,
                job.cursor.as_ref(),
                &event,
              );
            if job.records.is_empty()
              && event.get("emptyProof").and_then(Value::as_bool) != Some(true)
              && !no_progress
            {
              failure_code = Some("EMPTY_SOURCE_NOT_CONFIRMED".into());
            } else {
              let coverage = json!({"scope":coverage_scope(&job.operation),"extraction":"visible_dom","accessible":true,"sourcesRequested":job.targets.len(),
                "sourcesRead":job.sources_read.len(),"pagesRead":job.pages_read,"recordsObserved":job.records.len(),"completeness":if job.partial {"partial"} else {"complete"}});
              let mut coverage = coverage;
              coverage["unresolved"] = json!(job.gaps);
              let mut done = json!({"kind":"done","outcome":if no_progress {"partial"} else if job.records.is_empty() {"empty"} else if job.partial {"partial"} else {"results"},
                "count":job.records.len(),"partial":job.partial,"coverage":coverage});
              if let Some(cursor) = &job.next_cursor {
                done["nextCursor"] = json!(cursor);
              }
              to_publish.push((PublishContext::from(&*job), done));
              finished = true;
            }
          }
        }
      } else {
        match validate_data_event(provider, job, &event) {
          Ok(()) => {
            state.last_probe = Some(Instant::now());
            to_publish.push((PublishContext::from(&*job), event.take()));
          }
          Err(code) => failure_code = Some(code),
        }
      }
    }
  }
  for (job, mut value) in to_publish {
    if let Err(code) = publish_bound(&job, &mut value) {
      if let Ok(mut states) = PROVIDERS.lock() {
        if let Some(active) = states
          .get_mut(provider)
          .and_then(|state| state.active.as_mut())
          .filter(|active| active.id == request_id && active.nonce == nonce)
        {
          active.canceled = true;
        }
      }
      close_owned(
        &app,
        provider,
        &request_id,
        &nonce,
        "NATIVE_TRANSPORT_REJECTED",
      );
      return Err(code);
    }
  }
  if let Some(code) = failure_code {
    if ["auth", "error", "page_done"].contains(&kind.as_str()) {
      finish_error(&app, provider, &request_id, &nonce, &code);
    } else {
      close_owned(&app, provider, &request_id, &nonce, &code);
    }
    return Err(code);
  }
  if finished {
    if let Ok(mut states) = PROVIDERS.lock() {
      if let Some(state) = states.get_mut(provider).filter(|state| {
        state
          .active
          .as_ref()
          .is_some_and(|job| job.id == request_id && job.nonce == nonce)
      }) {
        // Завершение фоновой пробы не продлевает жизнь окна.
        if !state.active.as_ref().is_some_and(|job| job.probe_only) {
          state.last_busy = Instant::now();
        }
        state.active = None;
      }
    }
    schedule_pump(&app, provider);
  } else if navigate {
    navigate_active(&app, provider);
  }
  Ok(())
}

#[cfg(test)]
#[path = "social_tests.rs"]
mod relay_audit_tests;
