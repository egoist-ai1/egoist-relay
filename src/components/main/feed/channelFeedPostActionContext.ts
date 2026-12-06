import { getGlobal } from '../../../global';

import type { ApiChat, ApiMessage } from '../../../api/types';
import type { ChannelFeedPost } from './channelFeed';

import { isActionMessage, isMessageLocal } from '../../../global/helpers';
import { selectCanForwardMessage, selectChat, selectChatMessage } from '../../../global/selectors';
import { getServerTime } from '../../../util/serverTime';
import { canReadChannelFeedChat, canReadChannelFeedMessage } from './channelFeedPermissions';

type FeedActionContext = {
  global: ReturnType<typeof getGlobal>;
  chat: ApiChat;
};

export function isChannelFeedPostShareable(message: ApiMessage) {
  return Number.isSafeInteger(message.id) && message.id > 0 && !isMessageLocal(message)
    && !isActionMessage(message) && !message.isEphemeral && !message.isScheduled
    && (message.ttlPeriod === undefined || message.date + message.ttlPeriod > getServerTime());
}

export function getChannelFeedPostActionContext(
  accountId: string, { chat, message }: ChannelFeedPost,
): FeedActionContext | undefined {
  const global = getGlobal();
  if (!accountId || global.currentUserId !== accountId || global.passcode?.isScreenLocked) return undefined;

  const currentChat = selectChat(global, chat.id) || chat;
  const currentMessage = selectChatMessage(global, chat.id, message.id);
  if (message.chatId !== chat.id || currentChat.type !== 'chatTypeChannel'
    || !canReadChannelFeedChat(chat) || !canReadChannelFeedChat(currentChat)
    || !isChannelFeedPostShareable(message) || !canReadChannelFeedMessage(message)
    || (currentMessage && !canReadChannelFeedMessage(currentMessage))) return undefined;

  const resolvedChat = !currentChat.accessHash && chat.accessHash
    ? { ...currentChat, accessHash: chat.accessHash, isMin: chat.isMin }
    : currentChat;
  return { global, chat: resolvedChat };
}

export function canForwardChannelFeedPost({ global, chat }: FeedActionContext, post: ChannelFeedPost) {
  if (post.chat.isProtected || chat.isProtected) return false;

  const messages = post.albumMessages || [post.message];
  return messages.every((message) => {
    const current = selectChatMessage(global, chat.id, message.id);
    return canForwardChannelFeedMessage(global, message) && (!current || canForwardChannelFeedMessage(global, current));
  });
}

export function canForwardChannelFeedMessage(global: ReturnType<typeof getGlobal>, message: ApiMessage) {
  return isChannelFeedPostShareable(message) && canReadChannelFeedMessage(message)
    && !message.isProtected && !message.content.paidMedia && message.content.ttlSeconds === undefined
    && selectCanForwardMessage(global, message);
}
