use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::Manager;

const NODE_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const NODE_PROBE_POLL_INTERVAL: Duration = Duration::from_millis(25);

static NODE_BINARY: Mutex<Option<PathBuf>> = Mutex::new(None);

#[derive(serde::Serialize)]
pub(crate) struct McpLaunchConfig {
  command: String,
  args: [String; 1],
}

#[tauri::command]
pub(crate) fn relay_mcp_launch_config(webview: tauri::Webview) -> Result<McpLaunchConfig, String> {
  crate::shell_state::require_main(&webview)?;
  webview.app_handle().path().resource_dir()
    .ok()
    .and_then(|resources| bundled_mcp_config(&resources))
    .ok_or_else(|| "MCP_BUNDLED_RUNTIME_MISSING".into())
}

fn bundled_mcp_config(resources: &Path) -> Option<McpLaunchConfig> {
  if !resources.is_absolute() {
    return None;
  }
  let command = resources.join("runtime/node.exe");
  let entry = resources.join("runtime/research-mcp/src/research/mcp.mjs");
  if !command.is_file() || !entry.is_file() {
    return None;
  }
  Some(McpLaunchConfig {
    command: command.into_os_string().into_string().ok()?,
    args: [entry.into_os_string().into_string().ok()?],
  })
}

/// Р В РЎСџР РЋРЎвЂњР РЋРІР‚С™Р РЋР Р‰ Р В РЎвЂќ Node Р В Р’В·Р В Р’В°Р В РЎвЂ”Р В РЎвЂўР В РЎВР В РЎвЂР В Р вЂ¦Р В Р’В°Р В Р’ВµР РЋРІР‚С™Р РЋР С“Р РЋР РЏ: `node --version` Р В Р вЂ¦Р В Р’В° Р В РЎвЂќР В Р’В°Р В Р’В¶Р В РўвЂР РЋРЎвЂњР РЋР вЂ№ Р В РЎвЂўР В РЎвЂ”Р В Р’ВµР РЋР вЂљР В Р’В°Р РЋРІР‚В Р В РЎвЂР РЋР вЂ№ Р РЋР С“Р РЋРІР‚С™Р В РЎвЂўР В РЎвЂР В Р’В» Р В РўвЂР В РЎвЂў 2 Р РЋР С“.
pub(crate) fn find_node_binary(app: &tauri::AppHandle) -> Result<PathBuf, String> {
  cached_or_probe_node(&NODE_BINARY, || probe_node_candidates(app))
}

fn cached_or_probe_node(
  cache: &Mutex<Option<PathBuf>>, probe: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
  // Р В РЎСџР В Р’ВµР РЋР вЂљР В Р вЂ Р РЋРІР‚в„–Р В РІвЂћвЂ“ Р В РЎвЂ”Р В Р’В°Р РЋР вЂљР В Р’В°Р В Р’В»Р В Р’В»Р В Р’ВµР В Р’В»Р РЋР Р‰Р В Р вЂ¦Р РЋРІР‚в„–Р В РІвЂћвЂ“ Р В Р вЂ Р РЋРІР‚в„–Р В Р’В·Р В РЎвЂўР В Р вЂ  Р В РЎвЂ”Р РЋР вЂљР В РЎвЂўР В Р вЂ Р В Р’ВµР РЋР вЂљР РЋР РЏР В Р’ВµР РЋРІР‚С™ runtime, Р В РЎвЂўР РЋР С“Р РЋРІР‚С™Р В Р’В°Р В Р’В»Р РЋР Р‰Р В Р вЂ¦Р РЋРІР‚в„–Р В Р’Вµ Р В РЎвЂР РЋР С“Р В РЎвЂ”Р В РЎвЂўР В Р’В»Р РЋР Р‰Р В Р’В·Р РЋРЎвЂњР РЋР вЂ№Р РЋРІР‚С™ Р В Р’ВµР В РЎвЂ“Р В РЎвЂў Р РЋР вЂљР В Р’ВµР В Р’В·Р РЋРЎвЂњР В Р’В»Р РЋР Р‰Р РЋРІР‚С™Р В Р’В°Р РЋРІР‚С™.
  let mut cached = cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
  if let Some(node) = cached.as_ref().filter(|node| node.is_file()) {
    return Ok(node.clone());
  }
  *cached = None;
  let found = probe()?;
  *cached = Some(found.clone());
  Ok(found)
}

/// Р В Р Р‹Р В Р’В±Р РЋР вЂљР В РЎвЂўР РЋР С“Р В РЎвЂР РЋРІР‚С™Р РЋР Р‰ Р В РЎвЂќР РЋР РЉР РЋРІвЂљВ¬: Р В Р вЂ Р РЋРІР‚в„–Р В Р’В·Р РЋРІР‚в„–Р В Р вЂ Р В Р’В°Р РЋРІР‚С™Р РЋР Р‰, Р В РЎвЂќР В РЎвЂўР В РЎвЂ“Р В РўвЂР В Р’В° Р В Р’В·Р В Р’В°Р В РЎвЂ”Р РЋРЎвЂњР РЋР С“Р В РЎвЂќ Р В Р вЂ¦Р В Р’В°Р В РІвЂћвЂ“Р В РўвЂР В Р’ВµР В Р вЂ¦Р В Р вЂ¦Р В РЎвЂўР В РЎвЂ“Р В РЎвЂў Node Р В Р’В·Р В Р’В°Р В Р вЂ Р В Р’ВµР РЋР вЂљР РЋРІвЂљВ¬Р В РЎвЂР В Р’В»Р РЋР С“Р РЋР РЏ Р В РЎвЂўР РЋРІвЂљВ¬Р В РЎвЂР В Р’В±Р В РЎвЂќР В РЎвЂўР В РІвЂћвЂ“.
#[allow(dead_code)]
pub(crate) fn forget_node_binary() {
  *NODE_BINARY.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

fn probe_node_candidates(app: &tauri::AppHandle) -> Result<PathBuf, String> {
  let mut candidates = Vec::new();
  if let Ok(directory) = app.path().resource_dir() {
    candidates.push(directory.join("runtime/node.exe"));
    candidates.push(directory.join("node.exe"));
  }
  if let Ok(executable) = std::env::current_exe()
    && let Some(directory) = executable.parent() {
    candidates.push(directory.join("runtime/node.exe"));
    candidates.push(directory.join("resources/runtime/node.exe"));
  }
  #[cfg(debug_assertions)]
  candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../runtime/node.exe"));
  probe_existing_candidates(candidates, probe_node_binary)
}

fn probe_existing_candidates(
  candidates: Vec<PathBuf>, mut probe: impl FnMut(&Path) -> bool,
) -> Result<PathBuf, String> {
  let mut checked = Vec::new();
  candidates.into_iter().find(|candidate| {
    if !candidate.is_file() { return false; }
    let resolved = candidate.canonicalize().unwrap_or_else(|_| candidate.clone());
    if checked.contains(&resolved) { return false; }
    checked.push(resolved);
    probe(candidate)
  }).ok_or_else(|| "Bundled Node runtime is unavailable".to_string())
}

fn probe_node_binary(candidate: &std::path::Path) -> bool {
  let mut command = Command::new(candidate);
  command.arg("--version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
  hide_command_window(&mut command);
  let deadline = Instant::now() + NODE_PROBE_TIMEOUT;
  let Ok(mut child) = command.spawn() else { return false; };
  loop {
    match child.try_wait() {
      Ok(Some(status)) => return status.success(),
      Ok(None) if Instant::now() < deadline => {
        std::thread::sleep(NODE_PROBE_POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())));
      },
      _ => {
        let _ = child.kill();
        let _ = child.wait();
        return false;
      },
    }
  }
}

#[cfg(windows)]
pub(crate) fn hide_command_window(command: &mut Command) {
  use std::os::windows::process::CommandExt;
  const CREATE_NO_WINDOW: u32 = 0x08000000;
  const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x00004000;
  command.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
}

#[cfg(not(windows))]
pub(crate) fn hide_command_window(_command: &mut Command) {}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn concurrent_startup_does_one_node_probe() {
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const CALLERS: usize = 8;
    let directory = tempfile::tempdir().unwrap();
    let node = directory.path().join("node.exe");
    std::fs::write(&node, "").unwrap();
    let cache = Mutex::new(None);
    let entered = Barrier::new(CALLERS);
    let probes = AtomicUsize::new(0);
    std::thread::scope(|scope| {
      for _ in 0..CALLERS {
        scope.spawn(|| {
          entered.wait();
          assert_eq!(cached_or_probe_node(&cache, || {
            probes.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(100));
            Ok(node.clone())
          }), Ok(node.clone()));
        });
      }
    });
    assert_eq!(probes.into_inner(), 1);
  }

  #[test]
  fn failed_node_probe_can_retry_and_missing_cache_entry_can_be_replaced() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing.exe");
    let node = directory.path().join("node.exe");
    std::fs::write(&node, "").unwrap();
    let cache = Mutex::new(Some(missing));
    assert_eq!(cached_or_probe_node(&cache, || Err("probe failed".into())), Err("probe failed".into()));
    assert_eq!(cached_or_probe_node(&cache, || Ok(node.clone())), Ok(node.clone()));
    assert_eq!(cached_or_probe_node(&cache, || panic!("warm cache must avoid a probe")), Ok(node));
  }

  #[test]
  fn candidate_alias_is_skipped_and_fallback_is_probed() {
    let directory = tempfile::tempdir().unwrap();
    let first = directory.path().join("node.exe");
    let fallback = directory.path().join("fallback.exe");
    let child = directory.path().join("sub");
    std::fs::create_dir(&child).unwrap();
    for candidate in [&first, &fallback] { std::fs::write(candidate, "").unwrap(); }
    let paths = vec![first.clone(), child.join("../node.exe"), fallback.clone()];
    let mut probed = Vec::new();
    let selected = probe_existing_candidates(paths, |candidate| {
      probed.push(candidate.to_owned());
      candidate == fallback
    });
    assert_eq!(selected, Ok(fallback.clone()));
    assert_eq!(probed, [first, fallback]);
  }

  #[test]
  fn mcp_config_requires_both_bundled_files_in_an_absolute_installation() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let entry = root.join("runtime/research-mcp/src/research/mcp.mjs");
    std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
    std::fs::write(&entry, "").unwrap();
    assert!(bundled_mcp_config(root).is_none());
    let node = root.join("runtime/node.exe");
    std::fs::write(&node, "").unwrap();
    let config = bundled_mcp_config(root).unwrap();
    assert_eq!(Path::new(&config.command), node);
    assert_eq!(Path::new(&config.args[0]), entry);
    assert!(bundled_mcp_config(Path::new(".")).is_none());
  }
}
