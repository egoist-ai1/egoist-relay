import { getGlobal } from '../../../global';

import type { ChannelNewsOpen, ChannelNewsSurface } from '../../../api/gramjs/methods/newsEvents';
import type { ChannelFeedPost } from './channelFeed';

import { callApi } from '../../../api/gramjs/worker/connector';

const SEND_DELAY_MS = 5000;
const DOUBLE_CLICK_MS = 500;
const MAX_BATCH_SIZE = 100;

type Open = { accountId: string; post: ChannelFeedPost; surface: ChannelNewsSurface };

let pending: { accountId: string; events: ChannelNewsOpen[] } | undefined;
let timer: ReturnType<typeof setTimeout> | undefined;
let previous: { key: string; at: number } | undefined;

function flushOpens() {
  clearTimeout(timer);
  timer = undefined;
  const batch = pending;
  pending = undefined;
  if (!batch || getGlobal().currentUserId !== batch.accountId) return;
  void callApi('reportChannelNewsOpens', { events: batch.events }).catch(() => undefined);
}

export function recordChannelNewsOpen({ accountId, post, surface }: Open) {
  if (!post.chat.accessHash || !document.hasFocus() || document.hidden
    || accountId !== getGlobal().currentUserId) return;
  if (pending && pending.accountId !== accountId) flushOpens();

  const now = Date.now();
  const key = `${accountId}:${post.key}`;
  const repeated = previous?.key === key && now - previous.at < DOUBLE_CLICK_MS;
  previous = { key, at: now };
  if (repeated) return;

  pending ||= { accountId, events: [] };
  pending.events.push({
    peer: post.chat,
    msgId: post.message.id,
    surface,
    recommendation: post.recommendation,
    eventTime: Math.floor(now / 1000),
  });
  if (pending.events.length >= MAX_BATCH_SIZE) flushOpens();
  else timer ??= setTimeout(flushOpens, SEND_DELAY_MS);
}
