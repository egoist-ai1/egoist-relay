import type { ApiChat, ApiMessage } from '../../types';

export type ChannelFeedMode = 'recommended' | 'following';
export type ChannelFeedFailure = 'network' | 'access' | 'rateLimit';

export type ChannelFeedResult<T> = T | { error: ChannelFeedFailure; retryAt?: number };

export type ChannelFeedPosition = {
  chatId: string;
  id: number;
  date: number;
};

export type ChannelFeedEntry = {
  chat: ApiChat;
  message: ApiMessage;
  commentsCount?: number;
};

export type ChannelFeedItem =
  | { type: 'posts'; entries: ChannelFeedEntry[]; rank?: number }
  | { type: 'interests' };

export type ChannelFeedForYou = ChannelFeedResult<{
  items: ChannelFeedItem[];
  recommendationId?: string;
  hasMore: boolean;
}>;

export type ChannelFeedAdded = ChannelFeedResult<{
  items: ChannelFeedItem[];
  nextOffset?: ChannelFeedPosition;
  readPosition?: ChannelFeedPosition;
}>;

export type ChannelFeedRead = ChannelFeedResult<{ readPosition: ChannelFeedPosition }>;

export function compareChannelFeedPositions(left: ChannelFeedPosition, right: ChannelFeedPosition) {
  if (left.date !== right.date) return left.date - right.date;
  // Within one second the server ranks the smaller channel ID as newer.
  if (left.chatId !== right.chatId) return BigInt(left.chatId) < BigInt(right.chatId) ? -1 : 1;
  return left.id - right.id;
}
