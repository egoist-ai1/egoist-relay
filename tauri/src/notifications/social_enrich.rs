use serde::Deserialize;

use super::{MAX_BODY, MAX_TITLE, Service, bounded_text, trusted_origin};

pub(crate) const SCRIPT: &str = include_str!("social_enrich.js");
const MAX_PROBE_ITEMS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RichChannel {
  Notices,
  Inbox,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RichNoticeItem {
  pub(super) id: String,
  pub(super) channel: RichChannel,
  pub(super) title: String,
  pub(super) body: String,
  pub(super) avatar_url: Option<String>,
  pub(super) target_url: Option<String>,
}

pub(super) struct ProbePayload {
  pub(super) counts: [Option<u32>; 2],
  pub(super) items: Vec<RichNoticeItem>,
  pub(super) filtered_notices: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawItem {
  id: Option<String>,
  channel: Option<String>,
  title: Option<String>,
  body: Option<String>,
  avatar_url: Option<String>,
  target_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawProbe {
  Legacy([Option<u32>; 2]),
  Enriched {
    counts: [Option<u32>; 2],
    #[serde(default)]
    items: Vec<RawItem>,
    #[serde(default, rename = "filteredNotices")]
    filtered_notices: bool,
  },
}

pub(super) fn parse_probe_payload(service: Service, json: &str) -> Option<ProbePayload> {
  let parsed = serde_json::from_str::<RawProbe>(json).ok()?;
  match parsed {
    RawProbe::Legacy(counts) => Some(ProbePayload { counts, items: Vec::new(), filtered_notices: false }),
    RawProbe::Enriched { counts, items, filtered_notices } => {
      let mut clean = Vec::new();
      for raw in items.into_iter().take(MAX_PROBE_ITEMS) {
        let Some(id) = raw.id.map(|value| value.trim().to_owned()).filter(|value| !value.is_empty() && value.len() <= 160) else {
          continue;
        };
        let title = bounded_text(raw.title.as_deref().unwrap_or_default(), MAX_TITLE);
        let body = bounded_text(raw.body.as_deref().unwrap_or_default(), MAX_BODY);
        if title.is_empty() && body.is_empty() {
          continue;
        }
        let channel = match raw.channel.as_deref() {
          Some("inbox") => RichChannel::Inbox,
          _ => RichChannel::Notices,
        };
        let target_url = raw
          .target_url
          .filter(|value| value.len() <= 1024 && trusted_origin(service, value));
        clean.push(RichNoticeItem {
          id,
          channel,
          title,
          body,
          avatar_url: raw.avatar_url.filter(|value| value.len() <= 1024),
          target_url,
        });
      }
      Some(ProbePayload { counts, items: clean, filtered_notices })
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parses_legacy_counts_and_enriched_social_items_safely() {
    let legacy = parse_probe_payload(Service::X, "[2, 1]").expect("legacy counts");
    assert_eq!(legacy.counts, [Some(2), Some(1)]);
    assert!(legacy.items.is_empty());
    assert!(!legacy.filtered_notices);

    let enriched = parse_probe_payload(
      Service::Instagram,
      r#"{"counts":[0,2],"filteredNotices":true,"items":[
        {"id":"ig:dm:1","channel":"inbox","title":"Алекс (@alex) · Direct","body":"[Фото] Посмотри макет","avatarUrl":"https://instagram.fiev22-1.fna.fbcdn.net/a.jpg","targetUrl":"https://www.instagram.com/direct/t/12345/"},
        {"id":"bad","channel":"notices","title":"Evil","body":"x","targetUrl":"https://evil.example/phish"}
      ]}"#,
    )
    .expect("enriched payload");
    assert_eq!(enriched.counts, [Some(0), Some(2)]);
    assert!(enriched.filtered_notices);
    assert_eq!(enriched.items.len(), 2);
    assert_eq!(enriched.items[0].channel, RichChannel::Inbox);
    assert_eq!(
      enriched.items[0].target_url.as_deref(),
      Some("https://www.instagram.com/direct/t/12345/")
    );
    assert_eq!(enriched.items[1].target_url, None);
  }
}
