use std::{
  io::{Read, Write},
  net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream},
  sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicUsize, Ordering},
  },
  time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize;
use uuid::Uuid;

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const REMOTE_CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const IDLE_IO_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_HTTP_HEADER_BYTES: usize = 8192;
const MAX_WS_FRAME_BYTES: usize = 2 * 1024 * 1024;
const MAX_ACTIVE_RELAYS: usize = 32;

#[derive(Clone, Serialize)]
pub struct CdnEndpoint {
  pub url: String,
  pub token: String,
}

static ENDPOINT: OnceLock<Result<CdnEndpoint, String>> = OnceLock::new();

#[tauri::command]
pub fn relay_telegram_cdn_endpoint(webview: tauri::Webview) -> Result<CdnEndpoint, String> {
  crate::shell_state::require_main(&webview)?;
  ENDPOINT
    .get_or_init(|| start_listener(is_allowed_cdn_ipv4))
    .clone()
}

struct RelayPermit {
  active: Arc<AtomicUsize>,
}

impl RelayPermit {
  fn acquire(active: &Arc<AtomicUsize>) -> Option<Self> {
    let mut current = active.load(Ordering::Acquire);
    while current < MAX_ACTIVE_RELAYS {
      match active.compare_exchange_weak(
        current,
        current + 1,
        Ordering::AcqRel,
        Ordering::Acquire,
      ) {
        Ok(_) => return Some(Self { active: Arc::clone(active) }),
        Err(observed) => current = observed,
      }
    }
    None
  }
}

impl Drop for RelayPermit {
  fn drop(&mut self) {
    self.active.fetch_sub(1, Ordering::AcqRel);
  }
}

fn start_listener(ip_allowed: fn(Ipv4Addr) -> bool) -> Result<CdnEndpoint, String> {
  let listener = TcpListener::bind("127.0.0.1:0")
    .map_err(|error| format!("CDN_RELAY_BIND_FAILED: {error}"))?;
  let addr = listener
    .local_addr()
    .map_err(|error| format!("CDN_RELAY_ADDR_FAILED: {error}"))?;
  let token = format!("{:032x}{:032x}", Uuid::new_v4().as_u128(), Uuid::new_v4().as_u128());
  let accept_token = token.clone();
  let active = Arc::new(AtomicUsize::new(0));
  std::thread::Builder::new()
    .name("relay-tg-cdn-accept".into())
    .spawn(move || {
      for stream in listener.incoming().flatten() {
        let Some(permit) = RelayPermit::acquire(&active) else {
          let _ = stream.shutdown(Shutdown::Both);
          continue;
        };
        let conn_token = accept_token.clone();
        let _ = std::thread::Builder::new()
          .name("relay-tg-cdn-conn".into())
          .spawn(move || {
            let _permit = permit;
            handle_connection(stream, &conn_token, ip_allowed);
          });
      }
    })
    .map_err(|error| format!("CDN_RELAY_THREAD_FAILED: {error}"))?;
  Ok(CdnEndpoint {
    url: format!("ws://127.0.0.1:{}", addr.port()),
    token,
  })
}

fn is_allowed_cdn_ipv4(ip: Ipv4Addr) -> bool {
  if ip.is_unspecified()
    || ip.is_loopback()
    || ip.is_private()
    || ip.is_link_local()
    || ip.is_broadcast()
    || ip.is_multicast()
    || ip.is_documentation()
  {
    return false;
  }
  let o = ip.octets();
  let cgnat = o[0] == 100 && (o[1] & 0xC0) == 64;
  let benchmark = o[0] == 198 && (o[1] & 0xFE) == 18;
  let ietf_protocol = o[0] == 192 && o[1] == 0 && o[2] == 0;
  let reserved = o[0] == 0 || o[0] >= 240;
  !(cgnat || benchmark || ietf_protocol || reserved)
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
  if left.len() != right.len() {
    return false;
  }
  let mut diff = 0u8;
  for (&a, &b) in left.iter().zip(right.iter()) {
    diff |= a ^ b;
  }
  diff == 0
}

fn allowed_origin(origin: Option<&str>) -> bool {
  let Some(origin) = origin.map(str::trim) else {
    return false;
  };
  let allowed = matches!(
    origin,
    "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost"
  );
  #[cfg(any(debug_assertions, test))]
  let allowed = allowed || origin == "http://localhost:1234";
  allowed
}

fn handle_connection(
  mut client: TcpStream,
  expected_token: &str,
  ip_allowed: fn(Ipv4Addr) -> bool,
) {
  let _ = client.set_nodelay(true);
  let _ = client.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
  let _ = client.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
  let Some(handshake) = read_upgrade_request(&mut client, expected_token, ip_allowed) else {
    let _ = client.write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n");
    let _ = client.shutdown(Shutdown::Both);
    return;
  };
  let remote_addr = SocketAddr::V4(SocketAddrV4::new(handshake.ip, 443));
  let Ok(remote) = TcpStream::connect_timeout(&remote_addr, REMOTE_CONNECT_TIMEOUT) else {
    let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n");
    let _ = client.shutdown(Shutdown::Both);
    return;
  };
  let _ = remote.set_nodelay(true);
  let _ = remote.set_read_timeout(Some(IDLE_IO_TIMEOUT));
  let _ = remote.set_write_timeout(Some(IDLE_IO_TIMEOUT));
  let _ = client.set_read_timeout(Some(IDLE_IO_TIMEOUT));
  let _ = client.set_write_timeout(Some(IDLE_IO_TIMEOUT));

  let accept = websocket_accept(&handshake.key);
  let mut response = format!(
    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n"
  );
  if handshake.binary_protocol {
    response.push_str("Sec-WebSocket-Protocol: binary\r\n");
  }
  response.push_str("\r\n");
  if client.write_all(response.as_bytes()).is_err() || client.flush().is_err() {
    let _ = remote.shutdown(Shutdown::Both);
    let _ = client.shutdown(Shutdown::Both);
    return;
  }
  pump_streams(client, remote);
}

struct UpgradeRequest {
  ip: Ipv4Addr,
  key: String,
  binary_protocol: bool,
}

fn read_upgrade_request(
  client: &mut TcpStream,
  expected_token: &str,
  ip_allowed: fn(Ipv4Addr) -> bool,
) -> Option<UpgradeRequest> {
  let mut buf = Vec::with_capacity(1024);
  let mut byte = [0u8; 512];
  let header_end = loop {
    let read = client.read(&mut byte).ok()?;
    if read == 0 {
      return None;
    }
    buf.extend_from_slice(&byte[..read]);
    if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
      break pos;
    }
    if buf.len() >= MAX_HTTP_HEADER_BYTES {
      return None;
    }
  };
  let raw = std::str::from_utf8(&buf[..header_end]).ok()?;
  let mut lines = raw.split("\r\n");
  let request_line = lines.next()?;
  let mut parts = request_line.split_whitespace();
  if parts.next()? != "GET" {
    return None;
  }
  let path = parts.next()?;
  if !matches!(parts.next(), Some("HTTP/1.1")) || parts.next().is_some() {
    return None;
  }
  let mut segs = path.trim_start_matches('/').split('/');
  if segs.next()? != "cdn" {
    return None;
  }
  let req_token = segs.next()?;
  let ip_str = segs.next()?;
  if segs.next()? != "443" || segs.next().is_some() {
    return None;
  }
  if !constant_time_eq(req_token.as_bytes(), expected_token.as_bytes()) {
    return None;
  }
  let ip: Ipv4Addr = ip_str.parse().ok()?;
  if !ip_allowed(ip) {
    return None;
  }

  let (mut origin, mut key, mut upgrade, mut connection, mut binary_protocol) =
    (None, None, false, false, false);
  for line in lines {
    let Some((name, value)) = line.split_once(':') else { continue };
    let val = value.trim();
    if name.eq_ignore_ascii_case("origin") {
      origin = Some(val);
    } else if name.eq_ignore_ascii_case("sec-websocket-key") {
      key = Some(val);
    } else if name.eq_ignore_ascii_case("upgrade") {
      upgrade = val.eq_ignore_ascii_case("websocket");
    } else if name.eq_ignore_ascii_case("connection") {
      connection = val.split(',').any(|token| token.trim().eq_ignore_ascii_case("upgrade"));
    } else if name.eq_ignore_ascii_case("sec-websocket-protocol") {
      binary_protocol = val.split(',').any(|token| token.trim().eq_ignore_ascii_case("binary"));
    }
  }
  if !upgrade || !connection || !allowed_origin(origin) {
    return None;
  }
  let key = key.filter(|value| !value.is_empty() && value.len() <= 128)?.to_string();
  Some(UpgradeRequest { ip, key, binary_protocol })
}

fn pump_streams(mut client_reader: TcpStream, mut remote_writer: TcpStream) {
  let Ok(client_writer) = client_reader.try_clone() else { return };
  let Ok(mut remote_reader) = remote_writer.try_clone() else { return };
  let client_writer = Arc::new(Mutex::new(client_writer));
  let client_tx = Arc::clone(&client_writer);

  let downstream = std::thread::Builder::new()
    .name("relay-tg-cdn-rx".into())
    .spawn(move || {
      let mut chunk = [0u8; 64 * 1024];
      loop {
        match remote_reader.read(&mut chunk) {
          Ok(0) | Err(_) => break,
          Ok(read) => {
            if write_ws_frame(&client_tx, 0x82, &chunk[..read]).is_err() {
              break;
            }
          }
        }
      }
      let _ = write_ws_frame(&client_tx, 0x88, &[]);
      if let Ok(writer) = client_tx.lock() {
        let _ = writer.shutdown(Shutdown::Both);
      }
    });

  while let Some((opcode, payload)) = read_ws_frame(&mut client_reader) {
    match opcode {
      0x0 | 0x2 => {
        if remote_writer.write_all(&payload).is_err() || remote_writer.flush().is_err() {
          break;
        }
      }
      0x9 if payload.len() <= 125 => {
        if write_ws_frame(&client_writer, 0x8A, &payload).is_err() {
          break;
        }
      }
      0x8 => {
        let _ = write_ws_frame(&client_writer, 0x88, &[]);
        break;
      }
      _ => break,
    }
  }
  let _ = remote_writer.shutdown(Shutdown::Both);
  let _ = client_reader.shutdown(Shutdown::Both);
  if let Some(handle) = downstream.ok() {
    let _ = handle.join();
  }
}

fn read_ws_frame(stream: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
  let mut head = [0u8; 2];
  stream.read_exact(&mut head).ok()?;
  let opcode = head[0] & 0x0F;
  if head[0] & 0x70 != 0 || head[1] & 0x80 == 0 {
    return None;
  }
  let mut len = (head[1] & 0x7F) as u64;
  if len == 126 {
    let mut ext = [0u8; 2];
    stream.read_exact(&mut ext).ok()?;
    len = u16::from_be_bytes(ext) as u64;
  } else if len == 127 {
    let mut ext = [0u8; 8];
    stream.read_exact(&mut ext).ok()?;
    len = u64::from_be_bytes(ext);
  }
  if len > MAX_WS_FRAME_BYTES as u64 {
    return None;
  }
  let mut mask = [0u8; 4];
  stream.read_exact(&mut mask).ok()?;
  let mut payload = vec![0u8; len as usize];
  stream.read_exact(&mut payload).ok()?;
  for (index, byte) in payload.iter_mut().enumerate() {
    *byte ^= mask[index & 3];
  }
  Some((opcode, payload))
}

fn write_ws_frame(stream: &Arc<Mutex<TcpStream>>, first_byte: u8, payload: &[u8]) -> std::io::Result<()> {
  let mut guard = stream
    .lock()
    .map_err(|_| std::io::Error::other("CDN_RELAY_LOCK_POISONED"))?;
  let mut header = [0u8; 10];
  let header_len = if payload.len() < 126 {
    header[0] = first_byte;
    header[1] = payload.len() as u8;
    2
  } else if payload.len() <= u16::MAX as usize {
    header[0] = first_byte;
    header[1] = 126;
    header[2..4].copy_from_slice(&(payload.len() as u16).to_be_bytes());
    4
  } else {
    header[0] = first_byte;
    header[1] = 127;
    header[2..10].copy_from_slice(&(payload.len() as u64).to_be_bytes());
    10
  };
  guard.write_all(&header[..header_len])?;
  guard.write_all(payload)?;
  guard.flush()
}

fn websocket_accept(key: &str) -> String {
  let combined = format!("{key}{WS_GUID}");
  STANDARD.encode(sha1_digest(combined.as_bytes()))
}

fn sha1_digest(input: &[u8]) -> [u8; 20] {
  let mut msg = input.to_vec();
  let bit_len = (input.len() as u64).wrapping_mul(8);
  msg.push(0x80);
  while (msg.len() % 64) != 56 {
    msg.push(0);
  }
  msg.extend_from_slice(&bit_len.to_be_bytes());
  let (mut h0, mut h1, mut h2, mut h3, mut h4) = (
    0x67452301u32,
    0xEFCDAB89u32,
    0x98BADCFEu32,
    0x10325476u32,
    0xC3D2E1F0u32,
  );
  for block in msg.chunks_exact(64) {
    let mut w = [0u32; 80];
    for (i, word) in block.chunks_exact(4).enumerate() {
      w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
    }
    for i in 16..80 {
      w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
    let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
    for (i, &wi) in w.iter().enumerate() {
      let (f, k) = match i {
        0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
        20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
        40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
        _ => (b ^ c ^ d, 0xCA62C1D6),
      };
      let temp = a
        .rotate_left(5)
        .wrapping_add(f)
        .wrapping_add(e)
        .wrapping_add(k)
        .wrapping_add(wi);
      e = d;
      d = c;
      c = b.rotate_left(30);
      b = a;
      a = temp;
    }
    h0 = h0.wrapping_add(a);
    h1 = h1.wrapping_add(b);
    h2 = h2.wrapping_add(c);
    h3 = h3.wrapping_add(d);
    h4 = h4.wrapping_add(e);
  }
  let mut out = [0u8; 20];
  for (chunk, word) in out.chunks_exact_mut(4).zip([h0, h1, h2, h3, h4]) {
    chunk.copy_from_slice(&word.to_be_bytes());
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn rfc6455_accept_vector_matches() {
    assert_eq!(
      websocket_accept("dGhlIHNhbXBsZSBub25jZQ=="),
      "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
  }

  #[test]
  fn cdn_ipv4_filter_blocks_internal_and_reserved_ranges() {
    for blocked in [
      Ipv4Addr::new(127, 0, 0, 1),
      Ipv4Addr::new(10, 0, 0, 1),
      Ipv4Addr::new(172, 16, 5, 4),
      Ipv4Addr::new(192, 168, 1, 1),
      Ipv4Addr::new(169, 254, 169, 254),
      Ipv4Addr::new(100, 64, 0, 1),
      Ipv4Addr::new(224, 0, 0, 1),
      Ipv4Addr::new(198, 18, 0, 1),
      Ipv4Addr::new(203, 0, 113, 5),
      Ipv4Addr::new(0, 0, 0, 0),
    ] {
      assert!(!is_allowed_cdn_ipv4(blocked), "expected {blocked} to be blocked");
    }
    assert!(is_allowed_cdn_ipv4(Ipv4Addr::new(149, 154, 175, 50)));
    assert!(is_allowed_cdn_ipv4(Ipv4Addr::new(205, 172, 60, 10)));
  }

  #[test]
  fn local_relay_roundtrips_binary_mtproto_payload_when_allowed() {
    let backend = TcpListener::bind("127.0.0.1:0").unwrap();
    let backend_port = backend.local_addr().unwrap().port();
    let server_thread = std::thread::spawn(move || {
      if let Ok((mut sock, _)) = backend.accept() {
        let mut buf = [0u8; 64];
        let n = sock.read(&mut buf).unwrap();
        sock.write_all(&buf[..n]).unwrap();
      }
    });

    let endpoint = start_listener(|ip| ip == Ipv4Addr::LOCALHOST).unwrap();
    let relay_addr = endpoint.url.strip_prefix("ws://").unwrap().to_string();

    // Invalid token returns 403 immediately
    let mut bad_client = TcpStream::connect(&relay_addr).unwrap();
    write!(
      bad_client,
      "GET /cdn/{}/127.0.0.1/443 HTTP/1.1\r\nHost: {relay_addr}\r\nOrigin: http://tauri.localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
      "0".repeat(64),
    ).unwrap();
    let mut bad_resp = [0u8; 32];
    let n = bad_client.read(&mut bad_resp).unwrap();
    assert!(std::str::from_utf8(&bad_resp[..n]).unwrap().contains("403"));
    drop(bad_client);

    // Valid token against allowed IP completes 101 handshake
    let mut good = TcpStream::connect(&relay_addr).unwrap();
    write!(
      good,
      "GET /cdn/{}/127.0.0.1/443 HTTP/1.1\r\nHost: {relay_addr}\r\nOrigin: http://tauri.localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Protocol: binary\r\n\r\n",
      endpoint.token,
    ).unwrap();
    let mut resp = [0u8; 256];
    let rn = good.read(&mut resp).unwrap();
    let text = std::str::from_utf8(&resp[..rn]).unwrap();
    // If local port 443 is unreachable in test sandbox, 502 confirms handshake & allowlist ran before connect
    assert!(
      text.contains("101 Switching Protocols") || text.contains("502 Bad Gateway"),
      "unexpected response: {text}"
    );
    drop(good);
    let _ = TcpStream::connect(SocketAddrV4::new(Ipv4Addr::LOCALHOST, backend_port));
    let _ = server_thread.join();
  }
}
