import { Api as GramJs } from '../../../lib/gramjs';

import type {
  ChannelFeedAdded, ChannelFeedEntry, ChannelFeedForYou, ChannelFeedItem, ChannelFeedPosition,
  ChannelFeedRead, ChannelFeedResult,
} from './channelFeed.types';

import { CHANNEL_ID_BASE } from '../../../config';
import { buildApiChatFromPreview } from '../apiBuilders/chats';
import { buildApiMessage, buildApiThreadInfoFromMessage } from '../apiBuilders/messages';
import { getApiChatIdFromMtpPeer } from '../apiBuilders/peers';
import { processAndUpdateEntities } from '../updates/entityProcessor';
import { compareChannelFeedPositions } from './channelFeed.types';
import { invokeRequest } from './client';

const PAGE_LIMIT = 30;
const ADDED_FILTER_ID = 0;
const DEFAULT_FLOOD_WAIT_SECONDS = 30;

async function readFeed<T>(read: () => Promise<T>): Promise<ChannelFeedResult<T>> {
  try {
    return await read();
  } catch (error) {
    const message = error && typeof error === 'object' && 'errorMessage' in error
      ? String(error.errorMessage) : String(error);
    const wait = /FLOOD(?:_PREMIUM)?_WAIT(?:_(\d+))?/.exec(message);
    if (wait) {
      const seconds = error && typeof error === 'object' && 'seconds' in error ? error.seconds : wait[1];
      return { error: 'rateLimit', retryAt: Date.now() + (Number(seconds) || DEFAULT_FLOOD_WAIT_SECONDS) * 1000 };
    }
    if (/ACCESS_DENIED|PREMIUM_ACCOUNT_REQUIRED|CHANNEL_PRIVATE|FROZEN_METHOD_INVALID/.test(message)) {
      return { error: 'access' };
    }
    return { error: 'network' };
  }
}

export function buildChannelFeedPosition(position?: GramJs.FeedPosition): ChannelFeedPosition | undefined {
  if (!(position?.peer instanceof GramJs.PeerChannel) || position.id <= 0 || position.date <= 0) return undefined;
  return { chatId: getApiChatIdFromMtpPeer(position.peer), id: position.id, date: position.date };
}

function buildMtpPosition({ chatId, id, date }: ChannelFeedPosition) {
  return new GramJs.FeedPosition({
    date, id, peer: new GramJs.PeerChannel({ channelId: -BigInt(chatId) - CHANNEL_ID_BASE }),
  });
}

function buildEntries(chats: GramJs.TypeChat[]) {
  const channels = new Map(chats.flatMap((channel) => {
    if (!(channel instanceof GramJs.Channel) || !channel.broadcast || channel.megagroup) return [];
    const chat = buildApiChatFromPreview(channel);
    return chat && !chat.isForbidden ? [[chat.id, chat] as const] : [];
  }));
  return (messages: GramJs.TypeMessage[]): ChannelFeedEntry[] => messages.flatMap((raw) => {
    if (!(raw instanceof GramJs.Message) || !(raw.peerId instanceof GramJs.PeerChannel)) return [];
    const chat = channels.get(getApiChatIdFromMtpPeer(raw.peerId));
    const message = chat && buildApiMessage(raw);
    if (!chat || !message || message.id <= 0 || message.date <= 0) return [];
    const thread = buildApiThreadInfoFromMessage(raw);
    return [{ chat, message, commentsCount: thread?.isCommentsInfo ? thread.messagesCount : undefined }];
  });
}

function findOldest(messages: GramJs.TypeMessage[]) {
  let oldest: ChannelFeedPosition | undefined;
  for (const message of messages) {
    if (!('date' in message) || !(message.peerId instanceof GramJs.PeerChannel)
      || message.id <= 0 || message.date <= 0) continue;
    const position = { chatId: getApiChatIdFromMtpPeer(message.peerId), id: message.id, date: message.date };
    if (!oldest || compareChannelFeedPositions(position, oldest) < 0) oldest = position;
  }
  return oldest;
}

export function fetchFeedForYou(query?: string, refresh?: boolean): Promise<ChannelFeedForYou> {
  return readFeed(async () => {
    const result = await invokeRequest(new GramJs.feed.GetForYou({
      query: query?.trim() || undefined, refresh: refresh ? true : undefined, limit: PAGE_LIMIT,
    }), { shouldThrow: true });
    if (!result) throw new Error('Missing feed');
    const entries = buildEntries(result.chats);
    const items: ChannelFeedItem[] = [];
    const rawMessages: GramJs.TypeMessage[] = [];
    let rank = 0;
    for (const item of result.items) {
      if (item instanceof GramJs.FeedItemInterestCategories) {
        items.push({ type: 'interests' });
      } else if (item instanceof GramJs.FeedItemMessageGroup || item instanceof GramJs.FeedItemMessage) {
        rank++;
        const messages = item instanceof GramJs.FeedItemMessageGroup ? item.messages : [item.message];
        rawMessages.push(...messages);
        items.push({ type: 'posts', entries: entries(messages), rank });
      }
    }
    processAndUpdateEntities(new GramJs.feed.FeedMessages({ messages: rawMessages, chats: [], users: [] }));
    return {
      items, recommendationId: result.recommendationId?.toString(), hasMore: Boolean(result.items.length),
    };
  });
}

function requestAdded(offset?: ChannelFeedPosition, limit = PAGE_LIMIT) {
  return invokeRequest(new GramJs.feed.GetFeed({
    filterId: ADDED_FILTER_ID,
    offsetPosition: offset && buildMtpPosition(offset),
    addOffset: 0,
    limit,
    hash: 0n,
  }), { shouldThrow: true });
}

export function fetchFeedAdded(offset?: ChannelFeedPosition): Promise<ChannelFeedAdded> {
  return readFeed(async () => {
    const result = await requestAdded(offset);
    if (!result) throw new Error('Missing feed');
    if (result instanceof GramJs.feed.FeedMessagesNotModified) return { items: [] };
    const readPosition = buildChannelFeedPosition(result.readMaxPosition);
    if (!result.messages.length) return { items: [], readPosition };
    const entries = buildEntries(result.chats);
    const oldest = findOldest(result.messages);
    const min = buildChannelFeedPosition(result.minPosition);
    const next = min && (!oldest || compareChannelFeedPositions(min, oldest) <= 0) ? min : oldest;
    const nextOffset = next && (!offset || compareChannelFeedPositions(next, offset) < 0) ? next : undefined;
    const items = entries(result.messages).map((entry): ChannelFeedItem => ({ type: 'posts', entries: [entry] }));
    return { items, nextOffset, readPosition };
  });
}

export function readFeedAdded(position: ChannelFeedPosition): Promise<ChannelFeedRead> {
  return readFeed(async () => {
    const result = await invokeRequest(new GramJs.feed.ReadFeed({
      filterId: ADDED_FILTER_ID, maxPosition: buildMtpPosition(position),
    }), { shouldThrow: true });
    if (!result) throw new Error('Missing read confirmation');
    const updates = result instanceof GramJs.UpdateShort ? [result.update]
      : result instanceof GramJs.Updates || result instanceof GramJs.UpdatesCombined ? result.updates : [];
    let readPosition: ChannelFeedPosition | undefined;
    for (const update of updates) {
      if (!(update instanceof GramJs.UpdateReadFeed) || update.filterId !== ADDED_FILTER_ID) continue;
      const mark = buildChannelFeedPosition(update.maxPosition);
      if (mark && (!readPosition || compareChannelFeedPositions(mark, readPosition) > 0)) readPosition = mark;
    }
    if (readPosition && compareChannelFeedPositions(readPosition, position) >= 0) return { readPosition };
    const confirmed = await requestAdded(undefined, 1);
    const mark = confirmed instanceof GramJs.feed.FeedMessages && buildChannelFeedPosition(confirmed.readMaxPosition);
    if (!mark || compareChannelFeedPositions(mark, position) < 0) throw new Error('Missing read position');
    return { readPosition: mark };
  });
}
