import { Api as GramJs } from '../../../lib/gramjs';

import type { ApiPeer, ApiSponsoredMessage } from '../../types';
import type { ChannelFeedMode } from './channelFeed.types';

import { buildApiSponsoredMessage } from '../apiBuilders/messages';
import { buildInputPeer } from '../gramjsBuilders';
import { addMediaToLocalDb } from '../helpers/localDb';
import { invokeRequest } from './client';

export type ChannelNewsAdBatch = {
  messages: ApiSponsoredMessage[];
  firstAfter: number;
  postsBetween: number;
};

export type ChannelNewsSurface = 'feed' | 'added' | 'search';
export type ChannelNewsOpen = {
  peer: ApiPeer;
  msgId: number;
  surface: ChannelNewsSurface;
  eventTime: number;
  recommendation?: { id: string; rank: number };
};

export async function fetchChannelNewsSponsored({ mode }: { mode: ChannelFeedMode }): Promise<ChannelNewsAdBatch> {
  const result = await invokeRequest(new GramJs.feed.GetSponsoredMessages({
    forYou: mode === 'recommended' ? true : undefined,
  }), { shouldIgnoreErrors: true });
  if (!result || result instanceof GramJs.messages.SponsoredMessagesEmpty) {
    return { messages: [], firstAfter: 0, postsBetween: 0 };
  }

  const postsBetween = Math.max(0, result.postsBetween ?? 0);
  const firstAfter = Math.max(0, result.firstAfterPosts ?? postsBetween);
  const messages = result.messages.map((message) => {
    if (!message.randomId.length || !message.title.trim() || !/^(?:https?:\/\/|tg:\/\/)/i.test(message.url.trim())) {
      return undefined;
    }
    if (message.media) addMediaToLocalDb(message.media);
    return buildApiSponsoredMessage(message, '');
  }).filter(Boolean);
  return { messages, firstAfter, postsBetween };
}

export async function reportChannelNewsOpens({ events }: { events: ChannelNewsOpen[] }) {
  const oldest = Math.floor(Date.now() / 1000) - 3600;
  const batch = events.slice(0, 100).flatMap(({ peer, msgId, surface, eventTime, recommendation }) => {
    if (!peer.accessHash || msgId <= 0 || eventTime <= oldest) return [];
    const recommendationId = recommendation && /^-?\d+$/.test(recommendation.id)
      ? BigInt(recommendation.id) || undefined : undefined;
    const [randomId] = crypto.getRandomValues(new BigInt64Array(1));
    return [new GramJs.InputFeedEvent({
      peer: buildInputPeer(peer.id, peer.accessHash),
      msgId,
      action: 'open_post',
      surface,
      eventTime,
      recommendationId,
      recommendationRank: recommendationId ? recommendation?.rank : undefined,
      recommendationRole: recommendationId ? 'preview' : undefined,
      randomId: randomId || 1n,
    })];
  });
  if (!batch.length) return undefined;
  return invokeRequest(new GramJs.messages.ReportFeedEvents({ events: batch }), { shouldIgnoreErrors: true });
}
