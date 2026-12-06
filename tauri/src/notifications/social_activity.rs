use std::{collections::VecDeque, time::{Duration, Instant}};
use uuid::Uuid;

const DOCUMENT_SETTLE: Duration = Duration::from_secs(4);
const WEB_NOTICE_WAIT: Duration = Duration::from_secs(4);
// Сайт может отправить точное уведомление позже обновления счётчика.
// Сопоставляем по порядку показанные резервы того же сервиса, включая тихие.
const LATE_WEB_NOTICE: Duration = Duration::from_secs(15);
const MAX_SHOWN_FALLBACKS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FallbackChannel {
  Notifications,
  Inbox,
  General,
}

// Заголовок, уведомления, входящие. Отсутствующий сигнал не заменяет ноль.
type Reading = [Option<u32>; 3];

#[derive(Default)]
struct Activity {
  settle_until: Option<Instant>,
  previous: Reading,
  pending: [Option<(Instant, u32)>; 3],
  queued: Reading,
  exact_at: Option<Instant>,
  last_offer: Option<(Instant, [bool; 3])>,
  shown_fallbacks: VecDeque<(Instant, Uuid)>,
  ticket: u64,
}

impl Activity {
  fn rebase(&mut self, now: Instant) {
    self.settle_until = Some(now + DOCUMENT_SETTLE);
    self.previous = Reading::default();
    self.pending.fill(None);
    self.queued = Reading::default();
    self.last_offer = None;
    self.shown_fallbacks.clear();
    self.ticket = self.ticket.wrapping_add(1);
  }

  fn observe(&mut self, now: Instant, reading: Reading) -> Option<(u64, FallbackChannel)> {
    if self.settle_until.is_some_and(|until| now < until) {
      return None;
    }
    let was_queued = self.queued.iter().any(Option::is_some);
    let previous = std::mem::replace(&mut self.previous, reading);
    let nearby_exact = self.exact_at.is_some_and(|at| now.duration_since(at) <= WEB_NOTICE_WAIT);
    for index in 0..reading.len() {
      let comparable = reading[index].zip(previous[index]);
      let could_be_reflection = self.last_offer.is_some_and(|(at, channels)| {
        !channels[index] && now.duration_since(at) <= WEB_NOTICE_WAIT
      });
      if self.queued[index].is_some_and(|baseline| reading[index].is_none_or(|count| count <= baseline)) {
        self.queued[index] = None;
      }
      match comparable {
        Some((new, old)) if new > old && !nearby_exact && !could_be_reflection => {
          self.pending[index].get_or_insert((now, old));
        }
        Some((new, old)) if new >= old => {}
        _ => self.pending[index] = None,
      }
    }
    if was_queued && self.queued.iter().all(Option::is_none) {
      self.ticket = self.ticket.wrapping_add(1);
    }
    if self.pending.iter().flatten().any(|(at, _)| now.duration_since(*at) >= WEB_NOTICE_WAIT) {
      self.queued = self.pending.map(|signal| signal.map(|(_, baseline)| baseline));
      let channel = if self.queued[2].is_some() {
        FallbackChannel::Inbox
      } else if self.queued[1].is_some() {
        FallbackChannel::Notifications
      } else {
        FallbackChannel::General
      };
      self.pending.fill(None);
      self.last_offer = Some((now, self.queued.map(|baseline| baseline.is_some())));
      self.ticket = self.ticket.wrapping_add(1);
      return Some((self.ticket, channel));
    }
    None
  }

  fn record_web_notice(&mut self, now: Instant) -> Option<Uuid> {
    self.expire_fallbacks(now);
    if let Some((_, id)) = self.shown_fallbacks.pop_front() {
      // Точное уведомление уже сопоставлено с показанным. Более свежий рост остаётся в очереди.
      return Some(id);
    }
    self.exact_at = Some(now);
    self.pending.fill(None);
    self.queued = Reading::default();
    self.ticket = self.ticket.wrapping_add(1);
    None
  }

  fn record_fallback(&mut self, now: Instant, id: Uuid) {
    self.queued = Reading::default();
    self.ticket = self.ticket.wrapping_add(1);
    self.expire_fallbacks(now);
    if self.shown_fallbacks.len() == MAX_SHOWN_FALLBACKS {
      self.shown_fallbacks.pop_front();
    }
    self.shown_fallbacks.push_back((now, id));
  }

  fn expire_fallbacks(&mut self, now: Instant) {
    while self.shown_fallbacks.front().is_some_and(|(shown, _)| now.duration_since(*shown) > LATE_WEB_NOTICE) {
      self.shown_fallbacks.pop_front();
    }
  }

  fn is_current(&self, ticket: u64) -> bool {
    self.ticket == ticket
  }

  fn suppress_pending_notices(&mut self, now: Instant) {
    self.pending[0] = None;
    self.pending[1] = None;
    self.queued[0] = None;
    self.queued[1] = None;
    self.exact_at = Some(now);
    self.ticket = self.ticket.wrapping_add(1);
  }
}

// Адаптер WebView2. Состояние и вызовы COM остаются на UI-потоке.
use super::{
  Service, is_service_enabled, offer_rich_social_notice, offer_social_activity, read_web_string,
  social_enrich::{ProbePayload, parse_probe_payload},
  trusted_origin,
};
use std::{
  cell::RefCell,
  hash::{DefaultHasher, Hash, Hasher},
  sync::atomic::{AtomicU64, Ordering},
};
use tauri::{AppHandle, Manager};
use url::Url;
use webview2_com::{
  ExecuteScriptCompletedHandler, Microsoft::Web::WebView2::Win32::ICoreWebView2,
  NavigationCompletedEventHandler, NavigationStartingEventHandler, SourceChangedEventHandler,
};
use windows_core::{BOOL, HSTRING, PCWSTR};

const PROBE: &str = include_str!("social_activity.js");
const PROBE_INTERVAL: Duration = Duration::from_secs(2);
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(4);
static X_VIEW_ID: AtomicU64 = AtomicU64::new(0);
static INSTAGRAM_VIEW_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct ViewActivity {
  activity: Activity,
  navigation_id: Option<u64>,
  source: Option<u64>,
  ready: bool,
}

thread_local! {
  static X: RefCell<ViewActivity> = RefCell::default();
  static INSTAGRAM: RefCell<ViewActivity> = RefCell::default();
}

fn view_context(service: Service) -> (&'static str, &'static AtomicU64, &'static std::thread::LocalKey<RefCell<ViewActivity>>) {
  match service {
    Service::X => ("x_webview", &X_VIEW_ID, &X),
    Service::Instagram => ("instagram_webview", &INSTAGRAM_VIEW_ID, &INSTAGRAM),
    Service::Telegram => unreachable!("Only social webviews have unread counters"),
  }
}

pub(super) fn reset(service: Service) {
  view_context(service).2.with_borrow_mut(|view| view.activity.rebase(Instant::now()));
}

pub(super) fn record_web_notification(service: Service) -> Option<Uuid> {
  view_context(service).2.with_borrow_mut(|view| view.activity.record_web_notice(Instant::now()))
}

pub(super) fn record_fallback_shown(service: Service, id: Uuid) {
  view_context(service).2.with_borrow_mut(|view| view.activity.record_fallback(Instant::now(), id));
}

pub(super) fn fallback_still_current(service: Service, ticket: u64) -> bool {
  view_context(service).2.with_borrow(|view| view.ready && view.source.is_some() && view.activity.is_current(ticket))
}

fn source(core: &ICoreWebView2, service: Service) -> Option<(u64, bool)> {
  let raw = unsafe { read_web_string(|value| core.Source(value), 4096) }.ok()?;
  known_source(service, &raw)
}

fn known_source(service: Service, raw: &str) -> Option<(u64, bool)> {
  if !trusted_origin(service, raw) {
    return None;
  }
  let url = Url::parse(raw).ok()?;
  let path = url.path().trim_end_matches('/');
  let mut segments = path.split('/').filter(|segment| !segment.is_empty());
  let first = segments.next().unwrap_or_default();
  let instagram_activity = service == Service::Instagram && path == "/accounts/activity";
  if (first == "accounts" && !instagram_activity)
    || matches!(first, "login" | "logout" | "challenge" | "checkpoint" | "oauth" | "signup")
    || (service == Service::X && (first.is_empty()
      || matches!((first, segments.next()), ("i", Some("flow" | "oauth")))))
  {
    return None;
  }
  let title_supported = match service {
    Service::X => matches!(path, "/home" | "/notifications"),
    Service::Instagram => path.is_empty() || path == "/notifications" || instagram_activity,
    Service::Telegram => false,
  };
  let mut key = DefaultHasher::new();
  url.origin().hash(&mut key);
  path.hash(&mut key);
  Some((key.finish(), title_supported))
}

fn update_source(view: &mut ViewActivity, next: Option<u64>) {
  if view.source != next {
    view.source = next;
    view.activity.rebase(Instant::now());
  }
}

fn title_reading(core: &ICoreWebView2, service: Service) -> Option<u32> {
  let title = unsafe { read_web_string(|value| core.DocumentTitle(value), 160) }.ok()?;
  parse_title(service, &title)
}

fn parse_title(service: Service, title: &str) -> Option<u32> {
  let (count, label) = if let Some(prefix) = title.strip_prefix('(') {
    let (digits, label) = prefix.split_once(") ")?;
    let digits = digits.strip_suffix('+').unwrap_or(digits);
    if digits.is_empty() || digits.len() > 4 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
      return None;
    }
    (digits.parse().ok()?, label)
  } else {
    (0, title)
  };
  let known_label = match service {
    Service::X => matches!(label, "Home / X" | "Главная / X" | "Notifications / X" | "Уведомления / X"),
    Service::Instagram => label == "Instagram",
    Service::Telegram => false,
  };
  known_label.then_some(count)
}

fn reading_from_probe(service: Service, json: &str, title: Option<u32>) -> (Reading, ProbePayload) {
  let Some(payload) = parse_probe_payload(service, json) else {
    return (
      Reading::default(),
      ProbePayload { counts: [None, None], items: Vec::new(), filtered_notices: false },
    );
  };
  let reading = [
    title,
    payload.counts[0].filter(|count| *count <= 9999),
    payload.counts[1].filter(|count| *count <= 9999),
  ];
  (reading, payload)
}

pub(super) fn install(core: &ICoreWebView2, app: AppHandle, service: Service) -> windows_core::Result<()> {
  let (label, latest_view, state) = view_context(service);
  let id = latest_view.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
  state.with_borrow_mut(|view| {
    view.navigation_id = None;
    view.ready = true;
    view.source = source(core, service).map(|(key, _)| key);
    view.activity.rebase(Instant::now());
  });

  let mut event = 0;
  unsafe {
    core.add_NavigationStarting(&NavigationStartingEventHandler::create(Box::new(move |_, args| {
      let Some(args) = args else { return Ok(()); };
      if latest_view.load(Ordering::Relaxed) != id { return Ok(()); }
      let mut cancelled = BOOL::default();
      args.Cancel(&mut cancelled)?;
      if cancelled.as_bool() { return Ok(()); }
      let mut navigation_id = 0;
      args.NavigationId(&mut navigation_id)?;
      state.with_borrow_mut(|view| {
        view.navigation_id = Some(navigation_id);
        view.ready = false;
        view.activity.rebase(Instant::now());
      });
      Ok(())
    })), &mut event)?;
    core.add_SourceChanged(&SourceChangedEventHandler::create(Box::new(move |sender, _| {
      let Some(sender) = sender else { return Ok(()); };
      if latest_view.load(Ordering::Relaxed) != id { return Ok(()); }
      let next = source(&sender, service).map(|(key, _)| key);
      state.with_borrow_mut(|view| update_source(view, next));
      Ok(())
    })), &mut event)?;
    core.add_NavigationCompleted(&NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
      let (Some(sender), Some(args)) = (sender, args) else { return Ok(()); };
      if latest_view.load(Ordering::Relaxed) != id { return Ok(()); }
      let mut navigation_id = 0;
      let mut success = BOOL::default();
      let mut status = Default::default();
      args.NavigationId(&mut navigation_id)?;
      args.IsSuccess(&mut success)?;
      args.WebErrorStatus(&mut status)?;
      use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED;
      let next = source(&sender, service).map(|(key, _)| key);
      state.with_borrow_mut(|view| {
        if view.navigation_id.is_some_and(|active| active != navigation_id) { return; }
        view.ready = success.as_bool() || status == COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED;
        view.source = next;
        view.activity.rebase(Instant::now());
      });
      super::apply_enrich_config(&sender, service, false);
      Ok(())
    })), &mut event)?;
  }

  tauri::async_runtime::spawn(async move {
    loop {
      tokio::time::sleep(PROBE_INTERVAL).await;
      if latest_view.load(Ordering::Relaxed) != id { break; }
      let Some(view) = app.get_webview(label) else { break; };
      if !is_service_enabled(service) { continue; }
      let ui = app.clone();
      let (complete, response) = tokio::sync::oneshot::channel();
      if view.with_webview(move |platform| {
        if latest_view.load(Ordering::Relaxed) != id || !is_service_enabled(service) { return; }
        let Ok(core) = (unsafe { platform.controller().CoreWebView2() }) else { return; };
        let current = source(&core, service);
        let Some(epoch) = state.with_borrow_mut(|view| {
          update_source(view, current.map(|(key, _)| key));
          (view.ready && current.is_some()).then_some(view.activity.ticket)
        }) else { return; };
        let title_supported = current.is_some_and(|(_, supported)| supported);
        let title = title_supported.then(|| title_reading(&core, service)).flatten();
        let started = Instant::now();
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |result, json| {
          let _ = complete.send(());
          if result.is_err() || started.elapsed() > SCRIPT_TIMEOUT
            || latest_view.load(Ordering::Relaxed) != id || !is_service_enabled(service)
          {
            return Ok(());
          }
          let (reading, mut payload) = reading_from_probe(service, &json, title);
          for item in payload.items.drain(..) {
            offer_rich_social_notice(&ui, service, item);
          }
          let filtered_notices = payload.filtered_notices;
          let offered = state.with_borrow_mut(|view| {
            if !view.ready || view.activity.ticket != epoch { return None; }
            if filtered_notices {
              view.activity.suppress_pending_notices(Instant::now());
            }
            view.activity.observe(Instant::now(), reading)
          });
          if let Some((ticket, channel)) = offered
            && !(service == Service::X
              && super::is_x_following_only()
              && matches!(channel, FallbackChannel::Notifications | FallbackChannel::General))
          {
            offer_social_activity(&ui, service, ticket, channel);
          }
          Ok(())
        }));
        let script = HSTRING::from(PROBE);
        let _ = unsafe { core.ExecuteScript(PCWSTR(script.as_ptr()), &handler) };
      }).is_err() {
        break;
      }
      let _ = tokio::time::timeout(SCRIPT_TIMEOUT, response).await;
    }
  });
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn reading(channel: usize, count: u32) -> Reading {
    let mut reading = Reading::default();
    reading[channel] = Some(count);
    reading
  }

  #[test]
  fn empty_navigation_does_not_mask_a_rising_title() {
    let start = Instant::now();
    for (service, zero, unread) in [
      (Service::X, "Home / X", "(1) Home / X"),
      (Service::Instagram, "Instagram", "(1) Instagram"),
    ] {
      let mut activity = Activity::default();
      let (base, _) = reading_from_probe(service, "[0,0]", parse_title(service, zero));
      let (incoming, _) = reading_from_probe(service, "[0,0]", parse_title(service, unread));
      assert_eq!(activity.observe(start, base), None);
      assert_eq!(activity.observe(start, incoming), None);
      assert!(activity.observe(start + WEB_NOTICE_WAIT, incoming).is_some());
    }
  }

  #[test]
  fn related_title_and_badge_updates_share_one_fallback() {
    let mut activity = Activity::default();
    let start = Instant::now();
    assert_eq!(activity.observe(start, [Some(0), Some(0), None]), None);
    let title_first = [Some(1), Some(0), None];
    assert_eq!(activity.observe(start, title_first), None);
    let show = start + WEB_NOTICE_WAIT;
    assert!(activity.observe(show, title_first).is_some());
    let full_count = [Some(1), Some(1), None];
    assert_eq!(activity.observe(show + Duration::from_secs(1), full_count), None);
    assert_eq!(activity.observe(show + WEB_NOTICE_WAIT * 2, full_count), None);
    let nav_only = [Some(1), Some(2), None];
    let next = show + WEB_NOTICE_WAIT * 3;
    assert_eq!(activity.observe(next, nav_only), None);
    assert!(activity.observe(next + WEB_NOTICE_WAIT, nav_only).is_some());
  }

  #[test]
  fn same_counter_increase_can_follow_a_fallback_within_the_reflection_window() {
    let mut activity = Activity::default();
    let start = Instant::now();
    let id = Uuid::from_u128(1);
    assert_eq!(activity.observe(start, [Some(0), Some(0), None]), None);
    assert_eq!(activity.observe(start, [Some(1), Some(0), None]), None);
    let first_show = start + WEB_NOTICE_WAIT;
    assert!(activity.observe(first_show, [Some(1), Some(0), None]).is_some());
    activity.record_fallback(first_show, id);
    let second_rise = first_show + Duration::from_secs(1);
    let counters = [Some(2), Some(1), None];
    assert_eq!(activity.observe(second_rise, counters), None);
    assert_eq!(activity.record_web_notice(second_rise + Duration::from_secs(1)), Some(id));
    assert!(activity.observe(second_rise + WEB_NOTICE_WAIT, counters).is_some());
    assert_eq!(activity.observe(second_rise + WEB_NOTICE_WAIT * 2, counters), None);
  }

  #[test]
  fn blocked_probe_discards_the_title_but_missing_badges_do_not() {
    assert_eq!(reading_from_probe(Service::X, "false", Some(1)).0, [None, None, None]);
    assert_eq!(reading_from_probe(Service::X, "[null,null]", Some(1)).0, [Some(1), None, None]);
    assert_eq!(parse_title(Service::X, "(1) User / X"), None);
    assert_eq!(parse_title(Service::Instagram, "(1) Private chat • Instagram"), None);
  }

  #[test]
  fn navigation_badges_are_allowed_on_profiles_and_viewers_without_reading_their_titles() {
    for url in ["https://x.com/person", "https://x.com/person/status/123/photo/1"] {
      assert!(known_source(Service::X, url).is_some_and(|(_, title)| !title));
    }
    assert!(known_source(Service::Instagram, "https://www.instagram.com/accounts/activity/")
      .is_some_and(|(_, title)| title));
    for url in ["https://x.com/i/flow/login", "https://x.com.example.test/home"] {
      assert!(known_source(Service::X, url).is_none());
    }
    assert!(known_source(Service::Instagram, "https://www.instagram.com/accounts/login/").is_none());
  }

  #[test]
  fn stable_zero_can_rise_and_equal_or_lower_counts_remain_silent() {
    let mut activity = Activity::default();
    let start = Instant::now();
    activity.rebase(start);
    let ready = start + DOCUMENT_SETTLE;
    assert_eq!(activity.observe(ready, reading(1, 0)), None);
    let incoming = ready + Duration::from_secs(1);
    assert_eq!(activity.observe(incoming, reading(1, 1)), None);
    let show = incoming + WEB_NOTICE_WAIT;
    let (ticket, channel) = activity.observe(show, reading(1, 1)).expect("0 в†’ 1 must trigger once");
    assert_eq!(channel, FallbackChannel::Notifications);
    assert!(activity.is_current(ticket));
    assert_eq!(activity.observe(show, reading(1, 1)), None);
    assert_eq!(activity.observe(show, reading(1, 0)), None);
  }

  #[test]
  fn hydration_channel_switch_and_missing_sample_only_establish_baselines() {
    let mut activity = Activity::default();
    let start = Instant::now();
    activity.rebase(start);
    assert_eq!(activity.observe(start, reading(1, 0)), None);
    let ready = start + DOCUMENT_SETTLE;
    assert_eq!(activity.observe(ready, reading(1, 8)), None);
    assert_eq!(activity.observe(ready + WEB_NOTICE_WAIT, reading(1, 8)), None);
    assert_eq!(activity.observe(ready + WEB_NOTICE_WAIT, reading(2, 12)), None);
    assert_eq!(activity.observe(ready + WEB_NOTICE_WAIT, Reading::default()), None);
    assert_eq!(activity.observe(ready + WEB_NOTICE_WAIT, reading(2, 29)), None);
    assert_eq!(activity.observe(ready + WEB_NOTICE_WAIT * 2, reading(2, 29)), None);
  }

  #[test]
  fn exact_notice_cancels_fallback_and_late_audio_is_suppressed_once() {
    let mut activity = Activity::default();
    let start = Instant::now();
    assert_eq!(activity.observe(start, reading(1, 0)), None);
    assert_eq!(activity.observe(start, reading(1, 1)), None);
    assert_eq!(activity.record_web_notice(start), None);
    assert_eq!(activity.observe(start + WEB_NOTICE_WAIT, reading(1, 1)), None);
    let next = start + WEB_NOTICE_WAIT + Duration::from_secs(1);
    assert_eq!(activity.observe(next, reading(1, 2)), None);
    let show = next + WEB_NOTICE_WAIT;
    let (ticket, _) = activity.observe(show, reading(1, 2)).expect("Later signal is independent");
    let id = Uuid::from_u128(1);
    activity.record_fallback(show, id);
    assert_eq!(activity.record_web_notice(show + LATE_WEB_NOTICE), Some(id));
    assert!(!activity.is_current(ticket));
    assert_eq!(activity.record_web_notice(show + LATE_WEB_NOTICE), None);
  }

  #[test]
  fn late_notice_matches_only_once_within_fifteen_seconds() {
    let shown = Instant::now();
    for (elapsed, matches) in [
      (Duration::from_secs(1), true),
      (Duration::from_secs(3), true),
      (Duration::from_secs(15), true),
      (Duration::from_millis(15_001), false),
    ] {
      let mut activity = Activity::default();
      let id = Uuid::from_u128(1);
      activity.record_fallback(shown, id);
      assert_eq!(activity.record_web_notice(shown + elapsed), matches.then_some(id), "elapsed: {elapsed:?}");
      assert_eq!(activity.record_web_notice(shown + elapsed), None);
    }
  }

  #[test]
  fn late_notice_does_not_consume_another_services_fallback() {
    let shown = Instant::now();
    let id = Uuid::from_u128(1);
    view_context(Service::X).2.with_borrow_mut(|view| view.activity.record_fallback(shown, id));
    let received = shown + Duration::from_secs(3);
    assert_eq!(view_context(Service::Instagram).2.with_borrow_mut(|view| view.activity.record_web_notice(received)), None);
    assert_eq!(view_context(Service::X).2.with_borrow_mut(|view| view.activity.record_web_notice(received)), Some(id));
  }

  #[test]
  fn late_notices_return_shown_fallback_ids_in_order_after_popups_close() {
    let older = Uuid::from_u128(1);
    let latest = Uuid::from_u128(2);
    record_fallback_shown(Service::Instagram, older);
    record_fallback_shown(Service::Instagram, latest);
    // Закрытие карточки Windows не сбрасывает корреляцию с уже показанным резервом.
    assert_eq!(record_web_notification(Service::Instagram), Some(older));
    assert_eq!(record_web_notification(Service::Instagram), Some(latest));
    assert_eq!(record_web_notification(Service::Instagram), None);
  }

  #[test]
  fn late_notice_skips_expired_fallbacks_and_navigation_clears_the_remaining_queue() {
    let shown = Instant::now();
    let mut activity = Activity::default();
    activity.record_fallback(shown, Uuid::from_u128(1));
    activity.record_fallback(shown + Duration::from_secs(2), Uuid::from_u128(2));
    activity.record_fallback(shown + Duration::from_secs(4), Uuid::from_u128(3));
    let now = shown + Duration::from_secs(16);
    assert_eq!(activity.record_web_notice(now), Some(Uuid::from_u128(2)));
    activity.rebase(now);
    assert_eq!(activity.record_web_notice(now), None);
  }

  #[test]
  fn rebase_invalidates_queued_work_and_discards_the_previous_account_count() {
    let mut activity = Activity::default();
    let start = Instant::now();
    assert_eq!(activity.observe(start, reading(1, 0)), None);
    assert_eq!(activity.observe(start, reading(1, 1)), None);
    let show = start + WEB_NOTICE_WAIT;
    let (ticket, _) = activity.observe(show, reading(1, 1)).expect("Initial activity was queued");
    activity.rebase(show);
    assert!(!activity.is_current(ticket));
    let ready = show + DOCUMENT_SETTLE;
    assert_eq!(activity.observe(ready, reading(1, 15)), None);
    assert_eq!(activity.observe(ready + WEB_NOTICE_WAIT, reading(1, 15)), None);
  }

  #[test]
  fn disappearing_badge_invalidates_queued_work() {
    let mut activity = Activity::default();
    let start = Instant::now();
    assert_eq!(activity.observe(start, reading(1, 2)), None);
    assert_eq!(activity.observe(start, reading(1, 3)), None);
    let show = start + WEB_NOTICE_WAIT;
    let (ticket, _) = activity.observe(show, reading(1, 3)).expect("Initial activity was queued");
    assert_eq!(activity.observe(show, Reading::default()), None);
    assert!(!activity.is_current(ticket));
  }

  #[test]
  fn suppress_pending_notices_clears_title_and_notices_while_preserving_inbox() {
    let mut activity = Activity::default();
    let start = Instant::now();
    assert_eq!(activity.observe(start, [Some(0), Some(0), Some(0)]), None);
    assert_eq!(activity.observe(start, [Some(1), Some(2), Some(1)]), None);
    let suppress_at = start + Duration::from_secs(2);
    activity.suppress_pending_notices(suppress_at);
    let show = start + WEB_NOTICE_WAIT;
    let (_, channel) = activity
      .observe(show, [Some(1), Some(2), Some(1)])
      .expect("Inbox rise must survive notice suppression");
    assert_eq!(channel, FallbackChannel::Inbox);
  }
}
