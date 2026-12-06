import { Api as GramJs } from '../../../lib/gramjs';

import type { ApiChat, ApiChatInviteJoinWebView, ApiThemeParameters } from '../../types';

import { buildInputChannel } from '../gramjsBuilders';
import { sendApiUpdate } from '../updates/apiUpdateEmitter';
import { joinChannel } from './chats';
import { invokeRequest } from './client';

export type ChannelNewsCategory = {
  id: number;
  title: string;
  emoji?: string;
  emojiDocumentId?: string;
};

export type ChannelNewsInterestsData = {
  categories: ChannelNewsCategory[];
  selected: number[];
};

export async function fetchChannelNewsInterests(): Promise<ChannelNewsInterestsData | undefined> {
  const result = await invokeRequest(new GramJs.feed.GetInterestCategories({ hash: BigInt(0) }), {
    shouldIgnoreErrors: true,
  });
  if (!(result instanceof GramJs.feed.InterestCategories)) return undefined;

  return {
    categories: result.categories.map((category) => ({
      id: category.id,
      title: category.title,
      emoji: category.emoji,
      emojiDocumentId: category.emojiDocumentId?.toString(),
    })),
    selected: result.selected,
  };
}

export async function setChannelNewsInterests({ categoryIds }: { categoryIds: number[] }) {
  return (await invokeRequest(new GramJs.feed.SetInterestCategories({ categoryIds }), {
    shouldIgnoreErrors: true,
  })) === true;
}

export type ChannelNewsSubscriptionAction = 'add' | 'move' | 'remove';
export type ChannelNewsSubscriptionResult = 'updated' | 'pending' | ApiChatInviteJoinWebView;

export async function updateChannelNewsSubscription({
  chat, action, theme,
}: {
  chat: ApiChat;
  action: ChannelNewsSubscriptionAction;
  theme?: ApiThemeParameters;
}): Promise<ChannelNewsSubscriptionResult | undefined> {
  const channel = buildInputChannel(chat.id, chat.accessHash);
  const options = { shouldThrow: true } as const;

  try {
    if (action === 'add') {
      if (!chat.accessHash) return undefined;
      const result = await joinChannel({ channelId: chat.id, accessHash: chat.accessHash, theme, forNews: true });
      if (result?.type !== 'ok') return result;
    } else if (action === 'move') {
      const result = await invokeRequest(new GramJs.channels.EditChannelNews({ channel, news: true }), options);
      if (!result) return undefined;
    } else {
      const result = await invokeRequest(new GramJs.channels.LeaveChannel({ channel }), options);
      if (!result) return undefined;
    }
  } catch (error) {
    const message = error && typeof error === 'object' && 'errorMessage' in error ? error.errorMessage : undefined;
    return message === 'INVITE_REQUEST_SENT' ? 'pending' as const : undefined;
  }

  sendApiUpdate({
    '@type': 'updateChat',
    id: chat.id,
    chat: { isInNews: action !== 'remove', isNotJoined: true },
  });
  return 'updated' as const;
}
