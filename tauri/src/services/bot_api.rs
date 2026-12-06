use std::{sync::OnceLock, time::Duration};

use reqwest::{Client, ClientBuilder, RequestBuilder, StatusCode, header, redirect, retry};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

const BOT_API_ORIGIN: &str = "https://api.telegram.org";
const MAX_RESPONSE_BYTES: usize = 384 * 1024;
static CLIENT: OnceLock<Option<Client>> = OnceLock::new();

#[derive(Deserialize, Serialize)]
#[serde(tag = "method", rename_all = "camelCase", deny_unknown_fields)]
enum Operation {
  GetMe {},
  GetMyName {},
  GetMyDescription {},
  GetMyShortDescription {},
  GetMyCommands {},
  SetMyName { name: String },
  SetMyDescription { description: String },
  SetMyShortDescription { short_description: String },
  SetMyCommands { commands: Vec<BotCommand> },
  SetMySettings(Settings),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BotCommand {
  command: String,
  description: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Settings {
  supports_inline_queries: Option<bool>,
  inline_query_placeholder: Option<String>,
  needs_inline_query_location: Option<bool>,
  inline_feedback_share_denominator: Option<u16>,
  can_join_groups: Option<bool>,
  can_read_all_group_messages: Option<bool>,
  can_connect_to_business: Option<bool>,
  can_manage_bots: Option<bool>,
  supports_guest_queries: Option<bool>,
  supports_join_request_queries: Option<bool>,
  has_topics_enabled: Option<bool>,
  allows_users_to_create_topics: Option<bool>,
  has_topic_sidebar: Option<bool>,
  can_communicate_with_bots: Option<bool>,
  callback_query_mode: Option<CallbackQueryMode>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum CallbackQueryMode {
  Default,
  Auto,
  Inline,
}

#[derive(Deserialize, Serialize)]
struct BotFullInfo {
  id: u64,
  is_bot: bool,
  first_name: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  username: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  active_usernames: Option<Vec<String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  can_join_groups: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  can_read_all_group_messages: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  supports_guest_queries: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  supports_inline_queries: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  inline_query_placeholder: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  needs_inline_query_location: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  can_connect_to_business: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  has_main_web_app: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  has_topics_enabled: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  allows_users_to_create_topics: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  has_topic_sidebar: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  can_manage_bots: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  supports_join_request_queries: Option<bool>,
}

#[derive(Deserialize)]
struct Envelope {
  ok: bool,
  result: Option<Value>,
  error_code: Option<u16>,
  parameters: Option<ResponseParameters>,
}

#[derive(Deserialize)]
struct ResponseParameters {
  retry_after: Option<u32>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum ErrorCode {
  InvalidToken,
  InvalidParameters,
  Unauthorized,
  Forbidden,
  RateLimited,
  Timeout,
  Network,
  TelegramRejected,
  InvalidResponse,
  Unavailable,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BotApiError {
  code: ErrorCode,
  #[serde(skip_serializing_if = "Option::is_none")]
  retry_after: Option<u32>,
}

impl From<ErrorCode> for BotApiError {
  fn from(code: ErrorCode) -> Self {
    Self {
      code,
      retry_after: None,
    }
  }
}

#[tauri::command]
pub(crate) async fn telegram_bot_api(
  webview: tauri::Webview,
  token: Value,
  op: Value,
) -> Result<Value, BotApiError> {
  if webview.label() != "main" {
    return Err(ErrorCode::Forbidden.into());
  }
  // Разбираем аргументы сами, чтобы сообщение о неверном типе из Serde не вернуло исходное значение.
  let token = token
    .as_str()
    .filter(|value| valid_token(value))
    .ok_or(ErrorCode::InvalidToken)?;
  let operation: Operation =
    serde_json::from_value(op).map_err(|_| ErrorCode::InvalidParameters)?;
  operation.validate()?;
  let client = CLIENT
    .get_or_init(|| build_client().build().ok())
    .as_ref()
    .ok_or(ErrorCode::Unavailable)?;
  let result = send(operation.request(client, token)?, &operation).await?;
  if result.to_string().contains(token) {
    return Err(ErrorCode::InvalidResponse.into());
  }
  Ok(result)
}

fn valid_token(token: &str) -> bool {
  if token.len() > 80 {
    return false;
  }
  let Some((id, secret)) = token.split_once(':') else {
    return false;
  };
  !id.starts_with('0')
    && id.bytes().all(|byte| byte.is_ascii_digit())
    && id
      .parse::<u64>()
      .is_ok_and(|id| (1..(1 << 54)).contains(&id))
    && secret.len() >= 35
    && secret
      .bytes()
      .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn build_client() -> ClientBuilder {
  let _ = rustls::crypto::ring::default_provider().install_default();
  Client::builder()
    .https_only(true)
    .no_proxy()
    .redirect(redirect::Policy::none())
    .retry(retry::never())
    .connect_timeout(Duration::from_secs(5))
    .timeout(Duration::from_secs(12))
}

impl Operation {
  fn validate(&self) -> Result<(), ErrorCode> {
    let valid = match self {
      Self::SetMyName { name } => name.chars().take(65).count() <= 64,
      Self::SetMyDescription { description } => description.chars().take(513).count() <= 512,
      Self::SetMyShortDescription { short_description } => {
        short_description.chars().take(121).count() <= 120
      }
      Self::SetMyCommands { commands } => {
        commands.len() <= 100
          && commands.iter().all(|entry| {
            (1..=32).contains(&entry.command.len())
              && entry
                .command
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
              && (1..=256).contains(&entry.description.chars().take(257).count())
          })
      }
      Self::SetMySettings(settings) => {
        settings
          .inline_feedback_share_denominator
          .is_none_or(|value| matches!(value, 0 | 1 | 10 | 100 | 1000))
          && settings
            .inline_query_placeholder
            .as_ref()
            .is_none_or(|text| text.len() <= 4096)
      }
      _ => true,
    };
    valid.then_some(()).ok_or(ErrorCode::InvalidParameters)
  }

  fn request(&self, client: &Client, token: &str) -> Result<RequestBuilder, ErrorCode> {
    let mut params = serde_json::to_value(self).map_err(|_| ErrorCode::InvalidParameters)?;
    let fields = params.as_object_mut().ok_or(ErrorCode::InvalidParameters)?;
    let method = fields
      .remove("method")
      .ok_or(ErrorCode::InvalidParameters)?;
    let method = method.as_str().ok_or(ErrorCode::InvalidParameters)?;
    fields.retain(|_, value| !value.is_null());
    let body = params.to_string();
    if body.contains(token) {
      return Err(ErrorCode::InvalidParameters);
    }
    Ok(
      client
        .post(format!("{BOT_API_ORIGIN}/bot{token}/{method}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body),
    )
  }

  fn result(&self, value: Value) -> Result<Value, ErrorCode> {
    match self {
      Self::GetMe {} => {
        let bot: BotFullInfo =
          serde_json::from_value(value).map_err(|_| ErrorCode::InvalidResponse)?;
        if !bot.is_bot || !(1..(1 << 52)).contains(&bot.id) {
          return Err(ErrorCode::InvalidResponse);
        }
        serde_json::to_value(bot).map_err(|_| ErrorCode::InvalidResponse)
      }
      Self::GetMyName {} => text_result(value, "name"),
      Self::GetMyDescription {} => text_result(value, "description"),
      Self::GetMyShortDescription {} => text_result(value, "short_description"),
      Self::GetMyCommands {} => read_result::<Vec<BotCommand>>(value),
      _ if value == Value::Bool(true) => Ok(value),
      _ => Err(ErrorCode::InvalidResponse),
    }
  }
}

fn text_result(mut value: Value, key: &str) -> Result<Value, ErrorCode> {
  let text = value
    .as_object_mut()
    .and_then(|fields| fields.remove(key))
    .filter(Value::is_string)
    .ok_or(ErrorCode::InvalidResponse)?;
  Ok(Value::Object(
    [(key.to_owned(), text)].into_iter().collect(),
  ))
}

fn read_result<T: DeserializeOwned + Serialize>(value: Value) -> Result<Value, ErrorCode> {
  let result: T = serde_json::from_value(value).map_err(|_| ErrorCode::InvalidResponse)?;
  serde_json::to_value(result).map_err(|_| ErrorCode::InvalidResponse)
}

async fn send(request: RequestBuilder, operation: &Operation) -> Result<Value, BotApiError> {
  let mut response = request.send().await.map_err(network_error)?;
  let status = response.status();
  if !status.is_success() && status != StatusCode::TOO_MANY_REQUESTS {
    return Err(response_error(status.as_u16(), None));
  }

  let retry_after = response
    .headers()
    .get(header::RETRY_AFTER)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| value.parse().ok());
  let envelope = read_envelope(&mut response).await;
  if status == StatusCode::TOO_MANY_REQUESTS {
    let retry_after = envelope
      .ok()
      .and_then(|body| body.parameters)
      .and_then(|params| params.retry_after)
      .or(retry_after);
    return Err(response_error(status.as_u16(), retry_after));
  }

  let envelope = envelope?;
  if !envelope.ok {
    return Err(response_error(
      envelope.error_code.unwrap_or(400),
      envelope
        .parameters
        .and_then(|params| params.retry_after)
        .or(retry_after),
    ));
  }
  Ok(operation.result(envelope.result.ok_or(ErrorCode::InvalidResponse)?)?)
}

async fn read_envelope(response: &mut reqwest::Response) -> Result<Envelope, BotApiError> {
  if response
    .content_length()
    .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
  {
    return Err(ErrorCode::InvalidResponse.into());
  }
  let mut bytes = Vec::new();
  while let Some(chunk) = response.chunk().await.map_err(network_error)? {
    if chunk.len() > MAX_RESPONSE_BYTES - bytes.len() {
      return Err(ErrorCode::InvalidResponse.into());
    }
    bytes.extend_from_slice(&chunk);
  }
  serde_json::from_slice(&bytes).map_err(|_| ErrorCode::InvalidResponse.into())
}

fn network_error(error: reqwest::Error) -> BotApiError {
  if error.is_timeout() {
    ErrorCode::Timeout
  } else {
    ErrorCode::Network
  }
  .into()
}

fn response_error(status: u16, retry_after: Option<u32>) -> BotApiError {
  match status {
    401 | 404 => ErrorCode::Unauthorized,
    403 => ErrorCode::Forbidden,
    429 => {
      return BotApiError {
        code: ErrorCode::RateLimited,
        retry_after,
      };
    }
    400..=499 => ErrorCode::TelegramRejected,
    500..=599 => ErrorCode::Unavailable,
    _ => ErrorCode::InvalidResponse,
  }
  .into()
}

#[cfg(test)]
mod tests {
  use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    thread,
  };

  use serde_json::json;

  use super::*;

  const FAKE_SECRET: &str = "___________________________________";

  #[test]
  fn token_has_a_numeric_id_and_an_ascii_secret() {
    assert!(valid_token(&format!("123:{FAKE_SECRET}")));
    assert!(valid_token(&format!("10000000000000000:{FAKE_SECRET}")));
    for token in [
      format!("{FAKE_SECRET}\n"),
      format!("{FAKE_SECRET}:123"),
      format!("0:{FAKE_SECRET}"),
      format!("123:{FAKE_SECRET}/test"),
      format!("123:{FAKE_SECRET}%2F"),
      format!("123:{FAKE_SECRET}?next=https://example.invalid"),
      format!("123:{FAKE_SECRET}{}", "_".repeat(50)),
      format!("123:{FAKE_SECRET} "),
      "123:a".into(),
    ] {
      assert!(!valid_token(&token));
    }
  }

  #[test]
  fn operation_rejects_arbitrary_methods_and_fields() {
    for op in [
      json!({"method": "getUpdates"}),
      json!({"method": "getMe", "url": "https://example.invalid"}),
      json!({"method": "getMyCommands", "scope": {"type": "all_private_chats"}}),
      json!({"method": "setMySettings", "token": "invalid"}),
      json!({"method": "setMySettings", "callback_query_mode": "invalid"}),
      json!({"method": "setMyCommands", "commands": [{"command": "start", "description": "Start", "file_id": "1"}]}),
    ] {
      assert!(serde_json::from_value::<Operation>(op).is_err());
    }

    let invalid_commands = Operation::SetMyCommands {
      commands: vec![BotCommand {
        command: "/Start".into(),
        description: "Start".into(),
      }],
    };
    assert_eq!(
      invalid_commands.validate(),
      Err(ErrorCode::InvalidParameters)
    );
    let empty_commands = Operation::SetMyCommands { commands: vec![] };
    assert_eq!(empty_commands.validate(), Ok(()));
  }

  #[tokio::test]
  async fn builds_only_the_official_post_and_keeps_false_settings() {
    let token = format!("123:{FAKE_SECRET}");
    let operation: Operation = serde_json::from_value(json!({
      "method": "setMySettings", "can_read_all_group_messages": false, "inline_query_placeholder": "",
    })).unwrap();
    operation.validate().unwrap();
    let client = build_client().build().unwrap();
    let request = operation.request(&client, &token).unwrap().build().unwrap();
    assert_eq!(request.method(), reqwest::Method::POST);
    assert_eq!(request.url().scheme(), "https");
    assert_eq!(request.url().host_str(), Some("api.telegram.org"));
    assert!(request.url().path() == format!("/bot{token}/setMySettings"));
    assert!(request.url().query().is_none());
    assert_eq!(request.headers()[header::CONTENT_TYPE], "application/json");

    let body: Value = serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
    assert_eq!(
      body,
      json!({"can_read_all_group_messages": false, "inline_query_placeholder": ""})
    );
    let name = Operation::SetMyName {
      name: token.clone(),
    };
    assert!(matches!(
      name.request(&client, &token),
      Err(ErrorCode::InvalidParameters)
    ));
  }

  // Этот сервер получает запросы только по loopback. В реальные методы Bot API тесты не обращаются.
  async fn use_mock(
    status: &str,
    headers: &str,
    body: &str,
    operation: Operation,
  ) -> Result<Value, BotApiError> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let response = format!("HTTP/1.1 {status}\r\nConnection: close\r\n{headers}\r\n{body}");
    let server = thread::spawn(move || {
      let (stream, _) = listener.accept().unwrap();
      stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
      let mut stream = BufReader::new(stream);
      let mut line = String::new();
      stream.read_line(&mut line).unwrap();
      assert!(line.starts_with("POST "));
      while line != "\r\n" && !line.is_empty() {
        line.clear();
        stream.read_line(&mut line).unwrap();
      }
      stream.get_mut().write_all(response.as_bytes()).ok();
    });
    let client = build_client().https_only(false).build().unwrap();
    let result = send(client.post(format!("http://{address}/mock")), &operation).await;
    server.join().unwrap();
    result
  }

  #[tokio::test]
  async fn validates_response_shape_and_exposes_only_known_bot_fields() {
    let response = json!({"ok": true, "result": {
      "id": 123, "is_bot": true, "first_name": "Test", "can_read_all_group_messages": false,
      "unknown_field": "discarded",
    }});
    let result = use_mock("200 OK", "", &response.to_string(), Operation::GetMe {})
      .await
      .unwrap();
    assert_eq!(
      result,
      json!({"id": 123, "is_bot": true, "first_name": "Test", "can_read_all_group_messages": false})
    );

    for malformed in [
      r#"{"ok":true}"#,
      r#"{"ok":true,"result":false}"#,
      r#"{"result":true}"#,
    ] {
      let op = Operation::SetMyName {
        name: "Test".into(),
      };
      assert_eq!(
        use_mock("200 OK", "", malformed, op).await,
        Err(ErrorCode::InvalidResponse.into())
      );
    }
  }

  #[tokio::test]
  async fn ignores_provider_error_text_and_rejects_redirects() {
    let response =
      json!({"ok": false, "description": "provider detail", "parameters": {"retry_after": 32}});
    let error = use_mock(
      "429 Too Many Requests",
      "Retry-After: 60\r\n",
      &response.to_string(),
      Operation::GetMe {},
    )
    .await
    .unwrap_err();
    assert_eq!(
      serde_json::to_value(error).unwrap(),
      json!({"code": "rateLimited", "retryAfter": 32})
    );

    assert_eq!(
      use_mock("401 Unauthorized", "", "", Operation::GetMe {}).await,
      Err(ErrorCode::Unauthorized.into())
    );
    assert_eq!(
      use_mock(
        "302 Found",
        "Location: http://127.0.0.1:1/other\r\n",
        "",
        Operation::GetMe {}
      )
      .await,
      Err(ErrorCode::InvalidResponse.into())
    );
  }

  #[tokio::test]
  async fn caps_responses_with_or_without_a_declared_length() {
    let headers = format!("Content-Length: {}\r\n", MAX_RESPONSE_BYTES + 1);
    assert_eq!(
      use_mock("200 OK", &headers, "", Operation::GetMe {}).await,
      Err(ErrorCode::InvalidResponse.into())
    );

    let excess = " ".repeat(MAX_RESPONSE_BYTES);
    let body = format!("{MAX_RESPONSE_BYTES:x}\r\n{excess}\r\n1\r\n \r\n");
    assert_eq!(
      use_mock(
        "200 OK",
        "Transfer-Encoding: chunked\r\n",
        &body,
        Operation::GetMe {}
      )
      .await,
      Err(ErrorCode::InvalidResponse.into())
    );
  }
}
