//! Чистая логика восстановления сервисов X/Instagram: когда игнорировать resize, как ограничивать
//! пересоздание WebView, один автоповтор загрузки, замер времени begin -> ready.
//! Здесь нет обращений к WebView и окнам, поэтому всё проверяется юнит-тестами.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Не более `MAX_RECREATIONS` пересозданий WebView за `RECREATION_WINDOW` на сервис.
pub(super) const MAX_RECREATIONS: usize = 3;
pub(super) const RECREATION_WINDOW: Duration = Duration::from_secs(300);
/// Пауза перед единственным автоповтором загрузки.
pub(super) const AUTO_RETRY_DELAY: Duration = Duration::from_secs(3);
const MAX_NOTIFICATION_RETRY_DELAY: Duration = Duration::from_secs(120);

enum RetryPhase {
  Waiting(Instant),
  Queued(u64),
}

pub(super) struct NotificationRetry {
  phase: Option<RetryPhase>,
  ticket: u64,
  delay: Duration,
}

impl NotificationRetry {
  pub(super) const fn new() -> Self {
    Self { phase: None, ticket: 0, delay: AUTO_RETRY_DELAY }
  }

  pub(super) fn arm(&mut self, now: Instant) -> bool {
    if self.phase.is_some() { return false; }
    self.phase = Some(RetryPhase::Waiting(now + self.delay));
    true
  }

  pub(super) fn deadline(&self) -> Option<Instant> {
    match self.phase {
      Some(RetryPhase::Waiting(deadline)) => Some(deadline),
      _ => None,
    }
  }

  pub(super) fn queue(&mut self) -> Option<u64> {
    self.deadline()?;
    self.ticket = self.ticket.wrapping_add(1);
    self.phase = Some(RetryPhase::Queued(self.ticket));
    Some(self.ticket)
  }

  pub(super) fn finish_queue(&mut self, ticket: u64, allowed: bool) -> bool {
    if !matches!(self.phase, Some(RetryPhase::Queued(queued)) if queued == ticket) { return false; }
    self.cancel();
    if allowed {
      self.delay = (self.delay * 2).min(MAX_NOTIFICATION_RETRY_DELAY);
    }
    allowed
  }

  pub(super) fn cancel(&mut self) {
    self.phase = None;
  }

  pub(super) fn reset(&mut self) {
    self.cancel();
    self.delay = AUTO_RETRY_DELAY;
  }
}

/// Свёрнутое окно и нулевой размер дают `inner_size` 0x0; пересчёт bounds в этот момент
/// превращался в состояние error у активного сервиса.
pub(super) fn should_ignore_resize(minimized: bool, width: u32, height: u32) -> bool {
  minimized || width == 0 || height == 0
}

/// Окно скрыто для пользователя: свёрнуто либо убрано в трей.
pub(super) fn is_window_hidden(minimized: bool, visible: bool) -> bool {
  minimized || !visible
}

pub(super) struct RecreateLimiter {
  times: VecDeque<Instant>,
}

impl RecreateLimiter {
  pub(super) const fn new() -> Self {
    Self { times: VecDeque::new() }
  }

  /// Разрешает очередное пересоздание и запоминает его, либо отказывает.
  pub(super) fn allow(&mut self, now: Instant) -> bool {
    while let Some(first) = self.times.front() {
      if now.saturating_duration_since(*first) >= RECREATION_WINDOW {
        self.times.pop_front();
      } else {
        break;
      }
    }
    if self.times.len() >= MAX_RECREATIONS {
      return false;
    }
    self.times.push_back(now);
    true
  }
}

/// Один автоповтор на загрузку: первый вызов возвращает true, остальные false до `reset`.
pub(super) struct AutoRetry(AtomicBool);

impl AutoRetry {
  pub(super) const fn new() -> Self {
    Self(AtomicBool::new(false))
  }

  pub(super) fn take(&self) -> bool {
    !self.0.swap(true, Ordering::AcqRel)
  }

  pub(super) fn reset(&self) {
    self.0.store(false, Ordering::Release);
  }
}

/// Начало загрузки запоминается один раз за серию переходов, `finish` отдаёт длительность.
pub(super) struct LoadTimer(Mutex<Option<Instant>>);

impl LoadTimer {
  pub(super) const fn new() -> Self {
    Self(Mutex::new(None))
  }

  pub(super) fn begin(&self, now: Instant) {
    self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get_or_insert(now);
  }

  pub(super) fn finish(&self, now: Instant) -> Option<Duration> {
    self.0
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner())
      .take()
      .map(|started| now.saturating_duration_since(started))
  }
}

/// Ошибка операции над WebView. Таймаут (главный поток занят) не означает смерть контроллера:
/// пересоздавать WebView нужно только при `Dead`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WebviewOpError {
  /// Главный поток или проба не ответили вовремя; состояние WebView неизвестно.
  Timeout(String),
  /// WebView отсутствует или контроллер ответил ошибкой COM.
  Dead(String),
}

impl WebviewOpError {
  pub(super) fn is_dead(&self) -> bool {
    matches!(self, Self::Dead(_))
  }
}

impl std::fmt::Display for WebviewOpError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Timeout(message) | Self::Dead(message) => f.write_str(message),
    }
  }
}

impl From<WebviewOpError> for String {
  fn from(error: WebviewOpError) -> Self {
    error.to_string()
  }
}

/// Выполняет операцию; при таймауте повторяет один раз без пересоздания WebView.
pub(super) fn retry_on_timeout<T>(mut op: impl FnMut() -> Result<T, WebviewOpError>) -> Result<T, WebviewOpError> {
  match op() {
    Err(WebviewOpError::Timeout(_)) => op(),
    other => other,
  }
}

#[cfg(windows)]
#[link(name = "user32")]
unsafe extern "system" {
  fn GetWindowLongW(hwnd: *mut std::ffi::c_void, index: i32) -> i32;
  fn IsWindow(hwnd: *mut std::ffi::c_void) -> i32;
  fn IsWindowVisible(hwnd: *mut std::ffi::c_void) -> i32;
  fn ShowWindow(hwnd: *mut std::ffi::c_void, command: i32) -> i32;
}

#[cfg(windows)]
pub(crate) unsafe fn hide_native_window_checked(hwnd: *mut std::ffi::c_void) -> bool {
  const GWL_STYLE: i32 = -16;
  const SW_HIDE: i32 = 0;
  const WS_VISIBLE: i32 = 0x10000000;
  if hwnd.is_null() { return false; }
  unsafe {
    if IsWindow(hwnd) == 0 { return true; }
    ShowWindow(hwnd, SW_HIDE);
    IsWindow(hwnd) == 0
      || (GetWindowLongW(hwnd, GWL_STYLE) & WS_VISIBLE == 0 && IsWindowVisible(hwnd) == 0)
  }
}

#[cfg(windows)]
pub(super) fn park_webview(webview: &tauri::Webview, close_on_failure: bool) -> Result<(), WebviewOpError> {
  let (sender, receiver) = std::sync::mpsc::channel();
  webview.with_webview(move |platform| {
    let controller = platform.controller();
    let result = unsafe {
      let mut container = Default::default();
      let container_hidden = controller.ParentWindow(&mut container).is_ok()
        && hide_native_window_checked(container.0);
      let mut visible = windows_core::BOOL(1);
      let controller_hidden = controller.SetIsVisible(false).is_ok()
        && controller.IsVisible(&mut visible).is_ok() && !visible.as_bool();
      if container_hidden && controller_hidden {
        Ok(false)
      } else if container_hidden && close_on_failure {
        controller.Close().map(|_| true).map_err(|error| WebviewOpError::Dead(error.to_string()))
      } else {
        Err(WebviewOpError::Dead("WebView hiding could not be verified".to_string()))
      }
    };
    let _ = sender.send(result);
  }).map_err(|error| WebviewOpError::Timeout(error.to_string()))?;
  if receiver.try_recv()
    .map_err(|_| WebviewOpError::Timeout("WebView visibility was not confirmed".to_string()))?? {
    let _ = webview.close();
  }
  Ok(())
}

#[cfg(not(windows))]
pub(super) fn park_webview(webview: &tauri::Webview, close_on_failure: bool) -> Result<(), WebviewOpError> {
  let parked = webview.hide();
  if close_on_failure { parked.or_else(|_| webview.close()) } else { parked }
    .map_err(|error| WebviewOpError::Dead(error.to_string()))
}

pub(crate) fn park_window(window: &tauri::Window) -> bool {
  let _ = window.hide();
  #[cfg(windows)]
  {
    let Ok(hwnd) = window.hwnd() else {
      let _ = window.destroy();
      return false;
    };
    if unsafe { hide_native_window_checked(hwnd.0) } { return true; }
    let _ = window.destroy();
    unsafe { hide_native_window_checked(hwnd.0) }
  }
  #[cfg(not(windows))]
  {
    if matches!(window.is_visible(), Ok(false)) { return true; }
    let _ = window.destroy();
    matches!(window.is_visible(), Ok(false))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn notification_retry_recovers_after_a_long_outage_and_resets_when_ready() {
    let mut retry = NotificationRetry::new();
    let mut now = Instant::now();
    for delay in [3, 6, 12, 24, 48, 96, 120, 120] {
      assert!(retry.arm(now));
      let deadline = now + Duration::from_secs(delay);
      assert_eq!(retry.deadline(), Some(deadline));
      assert!(!retry.arm(now));
      let ticket = retry.queue().unwrap();
      assert!(retry.deadline().is_none());
      assert!(!retry.arm(deadline));
      assert!(retry.finish_queue(ticket, true));
      now = deadline;
    }
    retry.reset();
    assert!(retry.arm(now));
    assert_eq!(retry.deadline(), Some(now + AUTO_RETRY_DELAY));
  }

  #[test]
  fn notification_retry_drops_a_dispatched_job_after_policy_or_navigation_changes() {
    let mut retry = NotificationRetry::new();
    let now = Instant::now();
    assert!(retry.arm(now));
    let stale = retry.queue().unwrap();
    retry.cancel();
    assert!(retry.arm(now));
    let current = retry.queue().unwrap();
    assert!(!retry.finish_queue(stale, true));
    assert!(!retry.finish_queue(current, false));
    assert!(retry.arm(now));
    assert_eq!(retry.deadline(), Some(now + AUTO_RETRY_DELAY));
  }

  #[test]
  fn only_dead_error_requires_recreation() {
    assert!(WebviewOpError::Dead("com".into()).is_dead());
    assert!(!WebviewOpError::Timeout("slow".into()).is_dead());
    assert_eq!(String::from(WebviewOpError::Timeout("slow".into())), "slow");
  }

  #[test]
  fn timeout_is_retried_once_then_reported() {
    let mut calls = 0;
    let result = retry_on_timeout(|| {
      calls += 1;
      if calls == 1 { Err(WebviewOpError::Timeout("t".into())) } else { Ok(()) }
    });
    assert_eq!((result, calls), (Ok(()), 2));

    let mut calls = 0;
    let result: Result<(), _> = retry_on_timeout(|| {
      calls += 1;
      Err(WebviewOpError::Timeout("t".into()))
    });
    assert_eq!((result.map_err(|e| e.is_dead()), calls), (Err(false), 2));
  }

  #[test]
  fn dead_error_is_not_retried() {
    let mut calls = 0;
    let result: Result<(), _> = retry_on_timeout(|| {
      calls += 1;
      Err(WebviewOpError::Dead("d".into()))
    });
    assert!(result.is_err_and(|e| e.is_dead()));
    assert_eq!(calls, 1);
  }

  #[test]
  fn resize_is_ignored_for_minimized_or_empty_window() {
    assert!(should_ignore_resize(true, 1200, 800));
    assert!(should_ignore_resize(false, 0, 800));
    assert!(should_ignore_resize(false, 1200, 0));
    assert!(!should_ignore_resize(false, 1200, 800));
  }

  #[test]
  fn window_is_hidden_when_minimized_or_in_tray() {
    assert!(is_window_hidden(true, true));
    assert!(is_window_hidden(false, false));
    assert!(!is_window_hidden(false, true));
  }

  #[test]
  fn limiter_allows_three_per_window_then_recovers() {
    let start = Instant::now();
    let mut limiter = RecreateLimiter::new();
    assert!(limiter.allow(start));
    assert!(limiter.allow(start + Duration::from_secs(10)));
    assert!(limiter.allow(start + Duration::from_secs(20)));
    assert!(!limiter.allow(start + Duration::from_secs(30)));
    assert!(!limiter.allow(start + Duration::from_secs(299)));
    // Первое пересоздание вышло из окна, освободилось одно место
    assert!(limiter.allow(start + Duration::from_secs(300)));
    assert!(!limiter.allow(start + Duration::from_secs(301)));
  }

  #[test]
  fn auto_retry_is_single_until_reset() {
    let retry = AutoRetry::new();
    assert!(retry.take());
    assert!(!retry.take());
    retry.reset();
    assert!(retry.take());
  }

  #[test]
  fn load_timer_measures_from_first_begin() {
    let timer = LoadTimer::new();
    let start = Instant::now();
    assert_eq!(timer.finish(start), None);
    timer.begin(start);
    timer.begin(start + Duration::from_secs(5));
    assert_eq!(timer.finish(start + Duration::from_secs(8)), Some(Duration::from_secs(8)));
    assert_eq!(timer.finish(start + Duration::from_secs(9)), None);
  }
}
