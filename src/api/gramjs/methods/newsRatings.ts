import { Api as GramJs } from '../../../lib/gramjs';
import { generateRandomBigInt } from '../../../lib/gramjs/Helpers';

import type { ApiChat } from '../../types';

import { getServerTime } from '../../../util/serverTime';
import { buildInputPeer } from '../gramjsBuilders';
import { invokeRequest } from './client';

export function rateNewsPost({
  chat, messageId, isInteresting,
}: { chat: ApiChat; messageId: number; isInteresting: boolean }) {
  const peer = buildInputPeer(chat.id, chat.accessHash);
  const request = isInteresting
    ? new GramJs.feed.LikePost({ peer, msgId: messageId })
    : new GramJs.feed.DislikePost({ peer, msgId: messageId });
  return invokeRequest(request, { shouldThrow: true, shouldRetryOnTimeout: false });
}

export function hideNewsChannel({
  chat, recommendation,
}: { chat: ApiChat; recommendation?: { id: string; rank: number } }) {
  const recommendationId = recommendation ? BigInt(recommendation.id) : undefined;
  const event = new GramJs.InputFeedEvent({
    peer: buildInputPeer(chat.id, chat.accessHash),
    msgId: 0,
    action: 'hide_channel',
    surface: 'feed',
    eventTime: getServerTime(),
    randomId: generateRandomBigInt(),
    ...(recommendationId && {
      recommendationId,
      recommendationRank: recommendation!.rank,
      recommendationRole: 'preview',
    }),
  });
  return invokeRequest(new GramJs.messages.ReportFeedEvents({ events: [event] }), {
    shouldThrow: true,
    shouldRetryOnTimeout: false,
  });
}
