use tauri::AppHandle;
use url::{Host, Url};

pub(crate) const TELEGRAM_APP: &str = "telegram";
pub(crate) const X_APP: &str = "x";
pub(crate) const X_HOME_URL: &str = "https://x.com";
pub(crate) const X_LOGIN_URL: &str = "https://x.com/i/flow/login";
pub(crate) const X_WEBVIEW_LABEL: &str = "x_webview";
pub(crate) const X_AUTH_WINDOW_LABEL_PREFIX: &str = "x-auth";
pub(crate) const X_AUTH_WINDOW_TITLE: &str = "X — Вход";
pub(crate) const X_AUTH_WINDOW_WIDTH: f64 = 560.0;
pub(crate) const X_AUTH_WINDOW_HEIGHT: f64 = 760.0;
pub(crate) const X_AUTH_WINDOW_MIN_WIDTH: f64 = 420.0;
pub(crate) const X_AUTH_WINDOW_MIN_HEIGHT: f64 = 560.0;
pub(crate) const INSTAGRAM_APP: &str = "instagram";
pub(crate) const INSTAGRAM_HOME_URL: &str = "https://www.instagram.com";
pub(crate) const INSTAGRAM_LOGIN_URL: &str = "https://www.instagram.com/accounts/login/";
pub(crate) const INSTAGRAM_WEBVIEW_LABEL: &str = "instagram_webview";
pub(crate) const INSTAGRAM_STATUS_EVENT: &str = "multi-instagram-status";
pub(crate) const DEFAULT_SIDEBAR_WIDTH: i32 = 72;
pub(crate) const DEFAULT_TITLEBAR_HEIGHT: i32 = 40;
pub(crate) const X_STATUS_EVENT: &str = "multi-x-status";
pub(crate) const INSTAGRAM_ENHANCER_SCRIPT: &str =
  include_str!("../../../scripts/instagram-enhancer.js");
pub(crate) const X_ENHANCER_SCRIPT: &str = include_str!("../../../scripts/x-enhancer.js");

#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppBounds {
  pub x: i32,
  pub y: i32,
  pub width: i32,
  pub height: i32,
}

#[derive(serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServiceStatusPayload {
  pub(crate) state: &'static str,
  pub(crate) url: Option<String>,
  pub(crate) message: Option<String>,
}

#[cfg(windows)]
pub(crate) fn create_service_ready_script(token: &str) -> String {
  let token = serde_json::to_string(token).expect("The readiness token is serializable");
  format!(r#"(function () {{
    if (window.top !== window || window.location.protocol !== 'https:') return;
    const token = {token};
    let generation;
    let lastReportAt = -Infinity;
    let hasStopped = false;
    let timer;
    let poll;
    const observer = new MutationObserver(scheduleProbe);
    function probeReady(nextGeneration) {{
      if (nextGeneration !== undefined && generation !== nextGeneration) {{
        generation = nextGeneration;
        lastReportAt = -Infinity;
      }}
      if (hasStopped || generation === undefined || !document.body || performance.now() - lastReportAt < 750) return;
      const controls = document.querySelectorAll('button, input:not([type="hidden"]), textarea, select, a[href], [role="button"], [role="link"], [contenteditable="true"]');
      const hasVisibleControl = Array.from(controls).some((control) => {{
        if (control.matches(':disabled') || control.getAttribute('aria-disabled') === 'true'
          || control.closest('[inert], [aria-hidden="true"], [aria-busy="true"]')) return false;
        const bounds = control.getBoundingClientRect();
        if (bounds.width <= 0 || bounds.height <= 0 || bounds.bottom <= 0 || bounds.top >= window.innerHeight
          || bounds.right <= 0 || bounds.left >= window.innerWidth) return false;
        for (let node = control; node; node = node.parentElement) {{
          const style = getComputedStyle(node);
          // У потомка модального слоя может быть своё pointer-events: auto.
          if (style.visibility !== 'visible' || style.display === 'none' || style.opacity === '0'
            || (node === control && style.pointerEvents === 'none')) return false;
        }}
        return true;
      }});
      if (!hasVisibleControl) return;
      lastReportAt = performance.now();
      window.chrome?.webview?.postMessage(token + ':' + generation);
    }}
    function scheduleProbe() {{
      if (hasStopped || timer !== undefined || generation === undefined) return;
      timer = setTimeout(() => {{ timer = undefined; probeReady(); }}, 50);
    }}
    function stopProbe() {{
      hasStopped = true;
      observer.disconnect();
      if (timer !== undefined) clearTimeout(timer);
      if (poll !== undefined) clearInterval(poll);
      timer = undefined;
      poll = undefined;
    }}
    window.__egoistRelayProbeReady = probeReady;
    window.__egoistRelayStopReadyProbe = stopProbe;
    function startProbe() {{
      if (hasStopped || !document.documentElement) return;
      observer.observe(document.documentElement, {{ childList: true, subtree: true, attributes: true,
        attributeFilter: ['class', 'style', 'hidden', 'disabled', 'aria-disabled', 'aria-hidden', 'aria-busy', 'inert', 'role', 'href'] }});
      // CSS-анимации и загрузка стилей могут открыть контрол без изменения атрибутов DOM.
      if (poll === undefined) poll = setInterval(probeReady, 250);
      scheduleProbe();
    }}
    if (document.readyState === 'loading') {{
      document.addEventListener('DOMContentLoaded', startProbe, {{ once: true }});
    }} else {{ startProbe(); }}
    window.addEventListener('pagehide', stopProbe);
    window.addEventListener('pageshow', (event) => {{
      if (!event.persisted) return;
      hasStopped = false;
      lastReportAt = -Infinity;
      startProbe();
    }});
  }})();"#)
}

pub(crate) fn is_x_internal_url(url: &Url) -> bool {
  if url.as_str() == "about:blank" {
    return true;
  }
  if url.scheme() == "blob" {
    return Url::parse(url.path()).is_ok_and(|origin| is_x_internal_url(&origin));
  }
  if validate_remote_url(url.as_str()).is_err() || url.port_or_known_default() != Some(443) {
    return false;
  }
  let Some(host) = url.host_str() else {
    return false;
  };
  let host = host.to_ascii_lowercase();
  host == "x.com"
    || host.ends_with(".x.com")
    || host == "twitter.com"
    || host.ends_with(".twitter.com")
    || host == "t.co"
    || host.ends_with(".t.co")
    || host == "twimg.com"
    || host.ends_with(".twimg.com")
    || host == "appleid.apple.com"
    || host == "arkoselabs.com"
    || host.ends_with(".arkoselabs.com")
    || host == "recaptcha.net"
    || host.ends_with(".recaptcha.net")
    || host == "x.ai"
    || host.ends_with(".x.ai")
    || host == "grok.com"
    || host.ends_with(".grok.com")
    || host == "auth0.com"
    || host.ends_with(".auth0.com")
}

pub(crate) fn is_instagram_internal_url(url: &Url) -> bool {
  if url.as_str() == "about:blank" {
    return true;
  }
  if url.scheme() == "blob" {
    return Url::parse(url.path()).is_ok_and(|origin| is_instagram_internal_url(&origin));
  }
  if validate_remote_url(url.as_str()).is_err() || url.port_or_known_default() != Some(443) {
    return false;
  }
  let Some(host) = url.host_str() else {
    return false;
  };
  let host = host.to_ascii_lowercase();
  host == "instagram.com"
    || host.ends_with(".instagram.com")
    || host == "cdninstagram.com"
    || host.ends_with(".cdninstagram.com")
    || host == "meta.com"
    || host.ends_with(".meta.com")
    || ((host == "facebook.com" || host.ends_with(".facebook.com"))
      && is_facebook_auth_path(url.path()))
    || host == "facebook.net"
    || host.ends_with(".facebook.net")
    || host == "meta.ai"
    || host.ends_with(".meta.ai")
    || host == "fbcdn.net"
    || host.ends_with(".fbcdn.net")
    || host == "fbsbx.com"
    || host.ends_with(".fbsbx.com")
    || host == "threads.net"
    || host.ends_with(".threads.net")
    || host == "recaptcha.net"
    || host.ends_with(".recaptcha.net")
    || host == "arkoselabs.com"
    || host.ends_with(".arkoselabs.com")
    || host == "accountkit.com"
    || host.ends_with(".accountkit.com")
}

fn is_facebook_auth_path(path: &str) -> bool {
  let path = path.trim_start_matches('/');
  let path = path
    .split_once('/')
    .and_then(|(version, remainder)| {
      let (major, minor) = version.strip_prefix('v')?.split_once('.')?;
      if major.is_empty()
        || minor.is_empty()
        || !major.bytes().all(|value| value.is_ascii_digit())
        || !minor.bytes().all(|value| value.is_ascii_digit())
      {
        return None;
      }
      Some(remainder)
    })
    .unwrap_or(path);
  matches!(
    path.split('/').next().unwrap_or_default(),
    "login" | "login.php" | "dialog" | "checkpoint" | "recover" | "two_step_verification"
  )
}

pub(crate) fn validate_remote_url(value: &str) -> Result<Url, String> {
  let url = Url::parse(value).map_err(|error| format!("Invalid URL: {error}"))?;
  if !matches!(url.scheme(), "https" | "http") {
    return Err("Only HTTP(S) links are allowed".to_string());
  }
  match url.host() {
    Some(Host::Domain(domain)) if !is_local_domain(domain) => Ok(url),
    Some(Host::Ipv4(address)) if is_public_ipv4(address) => Ok(url),
    Some(Host::Ipv6(address))
      if !address.is_loopback()
        && !address.is_unique_local()
        && !address.is_unicast_link_local()
        && !address.is_unspecified()
        && !address.is_multicast()
        && address.to_ipv4().is_none_or(is_public_ipv4) =>
    {
      Ok(url)
    }
    Some(_) => Err("Local network navigation is not allowed".to_string()),
    None => Err("URL host is missing".to_string()),
  }
}

pub(crate) fn is_public_ipv4(address: std::net::Ipv4Addr) -> bool {
  !address.is_private()
    && !address.is_loopback()
    && !address.is_link_local()
    && !address.is_unspecified()
    && !address.is_broadcast()
    && !address.is_multicast()
    && address.octets()[0] != 0
    && address.octets()[0] < 240
}

pub(crate) fn is_local_domain(host: &str) -> bool {
  let host = host.trim_end_matches('.').to_ascii_lowercase();
  host.eq_ignore_ascii_case("localhost")
    || host.ends_with(".localhost")
    || host.ends_with(".local")
    || host.ends_with(".internal")
    || host.ends_with(".lan")
    || host == "home.arpa"
    || host.ends_with(".home.arpa")
}

pub(crate) fn is_service_internal_url(service: &str, url: &Url) -> bool {
  if service == X_APP {
    is_x_internal_url(url)
  } else {
    is_instagram_internal_url(url)
  }
}

pub(crate) fn open_external_navigation(app_handle: &AppHandle, url: &Url) {
  if validate_remote_url(url.as_str()).is_err() {
    return;
  }
  use tauri_plugin_shell::ShellExt;
  #[allow(deprecated)]
  if let Err(error) = app_handle.shell().open(url.as_str(), None) {
    log::error!("Failed to open an external link: {error}");
  }
}

pub(crate) fn set_media_active(webview: &tauri::Webview, is_active: bool) {
  let script = format!(
    "if (typeof window.__egoistRelaySetActive === 'function') window.__egoistRelaySetActive({is_active});"
  );
  if let Err(error) = webview.eval(script) {
    log::debug!(
      "Failed to update media visibility in {}: {error}",
      webview.label()
    );
  }
}

pub(crate) fn service_login_url(service: &str) -> Url {
  let url = if service == X_APP {
    X_LOGIN_URL
  } else {
    INSTAGRAM_LOGIN_URL
  };
  Url::parse(url).expect("The canonical sign-in URL is valid")
}

pub(crate) fn is_google_sign_in(url: &Url) -> bool {
  url
    .host_str()
    .is_some_and(|host| host.trim_end_matches('.') == "accounts.google.com")
}

pub(crate) fn parse_x_home_url() -> Result<Url, String> {
  Url::parse(X_HOME_URL).map_err(|error| format!("Invalid X home URL: {error}"))
}

pub(crate) fn parse_instagram_home_url() -> Result<Url, String> {
  Url::parse(INSTAGRAM_HOME_URL).map_err(|error| format!("Invalid Instagram home URL: {error}"))
}

pub(crate) fn parse_initial_service_url(service: &str) -> Result<Url, String> {
  #[cfg(windows)]
  {
    let _ = service;
    Url::parse("about:blank").map_err(|error| format!("Invalid initial service URL: {error}"))
  }
  #[cfg(not(windows))]
  {
    if service == X_APP {
      parse_x_home_url()
    } else {
      parse_instagram_home_url()
    }
  }
}

pub(crate) fn default_x_bounds(window: &tauri::Window) -> AppBounds {
  let scale = window.scale_factor().unwrap_or(1.0).max(f64::EPSILON);
  let size = window.inner_size().unwrap_or_default();
  AppBounds {
    x: DEFAULT_SIDEBAR_WIDTH,
    y: DEFAULT_TITLEBAR_HEIGHT,
    width: ((f64::from(size.width) / scale) as i32 - DEFAULT_SIDEBAR_WIDTH).max(1),
    height: ((f64::from(size.height) / scale) as i32 - DEFAULT_TITLEBAR_HEIGHT).max(1),
  }
}

#[cfg(test)]
mod sign_in_tests {
  use super::*;

  #[test]
  fn browser_sign_in_starts_on_the_account_service() {
    for (service, host, path) in [
      (X_APP, "x.com", "/i/flow/login"),
      (INSTAGRAM_APP, "www.instagram.com", "/accounts/login/"),
    ] {
      let url = service_login_url(service);
      assert_eq!(url.scheme(), "https");
      assert_eq!(url.host_str(), Some(host));
      assert_eq!(url.path(), path);
      assert!(url.query().is_none());
      assert!(url.fragment().is_none());
      assert!(is_service_internal_url(service, &url));
    }
  }

  #[test]
  fn google_popup_detection_accepts_the_dns_root_dot_and_rejects_lookalikes() {
    for address in [
      "https://accounts.google.com/gsi/select?state=fixture",
      "https://accounts.google.com./gsi/select?state=fixture",
    ] {
      assert!(is_google_sign_in(&Url::parse(address).unwrap()));
    }
    for address in [
      "https://accounts.google.com.example.org/",
      "https://example.org/accounts.google.com/",
    ] {
      assert!(!is_google_sign_in(&Url::parse(address).unwrap()));
    }
  }
}
