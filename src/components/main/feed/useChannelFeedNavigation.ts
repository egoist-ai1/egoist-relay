import { useEffect, useRef, useState } from '../../../lib/teact/teact';
import { getActions, getGlobal, setGlobal } from '../../../global';

import type { TabState } from '../../../global/types';
import type { MessageList } from '../../../types';
import type { ChannelFeedPost } from './channelFeed';

import { requestNextMutation } from '../../../lib/fasterdom/fasterdom';
import { addChats } from '../../../global/reducers';
import { updateTabState } from '../../../global/reducers/tabs';
import { replaceTabThreadParam } from '../../../global/reducers/threads';
import {
  selectChat, selectCurrentMessageList, selectTabState, selectViewportIds,
} from '../../../global/selectors';
import { selectScrollOffset } from '../../../global/selectors/threads';
import { CHANNEL_FEED_HEADER_ID, CHANNEL_FEED_RETURN_ID } from './channelFeedNavigation';
import { canReadChannelFeedChat, canReadChannelFeedMessage } from './channelFeedPermissions';

import useLastCallback from '../../../hooks/useLastCallback';

type FeedState = {
  accountId: string;
  view: 'chats' | 'feed' | 'post';
  returnPostKey?: string;
};

type ChatNavigation = {
  tab: Pick<TabState, 'messageLists' | 'isLeftColumnShown' | 'chatInfo' | 'forumPanelChatId'>;
  messageList?: MessageList;
  viewportIds?: number[];
  scrollOffset?: number;
  scrollElement?: HTMLElement;
  scrollTop?: number;
};

export default function useChannelFeedNavigation(accountId?: string, isLocked?: boolean, unavailable?: string) {
  const [state, setState] = useState<FeedState>();
  const originRef = useRef<ChatNavigation>();
  const activeState = state?.accountId === accountId && !isLocked ? state : undefined;

  const restoreChats = useLastCallback(() => {
    const origin = originRef.current;
    if (!origin) return;
    originRef.current = undefined;
    let global = getGlobal();
    const messageLists = origin.tab.messageLists.filter(({ chatId }) => {
      const chat = selectChat(global, chatId);
      return !chat || canReadChannelFeedChat(chat);
    });
    global = updateTabState(global, { ...origin.tab, messageLists, focusedMessage: undefined });
    if (origin.messageList && messageLists.includes(origin.messageList)) {
      const { chatId, threadId } = origin.messageList;
      global = replaceTabThreadParam(global, chatId, threadId, 'viewportIds', origin.viewportIds);
      global = replaceTabThreadParam(global, chatId, threadId, 'scrollOffset', origin.scrollOffset);
    }
    setGlobal(global);
    getActions().updatePageTitle();
    requestNextMutation(() => {
      if (origin.scrollElement?.isConnected && origin.scrollTop !== undefined) {
        origin.scrollElement.scrollTop = origin.scrollTop;
      }
    });
  });

  useEffect(() => {
    if (!state || activeState) return;
    if (state.accountId === accountId && state.returnPostKey) restoreChats();
    originRef.current = undefined;
    setState(undefined);
  }, [accountId, state, activeState, restoreChats]);

  const openFeed = useLastCallback(() => {
    if (!accountId || isLocked) return;
    const global = getGlobal();
    const {
      messageLists, isLeftColumnShown, chatInfo, forumPanelChatId,
    } = selectTabState(global);
    const messageList = selectCurrentMessageList(global);
    const scrollElement = document.querySelector<HTMLElement>('#MiddleColumn .MessageList.custom-scroll') || undefined;
    originRef.current = {
      tab: {
        messageLists, isLeftColumnShown, chatInfo, forumPanelChatId,
      },
      messageList,
      ...(messageList && {
        viewportIds: selectViewportIds(global, messageList.chatId, messageList.threadId),
        scrollOffset: selectScrollOffset(global, messageList.chatId, messageList.threadId),
        scrollElement,
        scrollTop: scrollElement?.scrollTop,
      }),
    };
    setState({ accountId, view: 'feed' });
  });

  const closeFeed = useLastCallback(() => {
    if (!activeState) return;
    if (activeState.returnPostKey) restoreChats();
    originRef.current = undefined;
    setState({ accountId: activeState.accountId, view: 'chats' });
    requestNextMutation(() => {
      const launcher = document.getElementById(CHANNEL_FEED_HEADER_ID);
      if (launcher?.offsetWidth) {
        launcher.focus({ preventScroll: true });
        return;
      }
      Array.from(document.querySelectorAll<HTMLButtonElement>('.DropdownMenu.main-menu > button'))
        .find((button) => button.offsetWidth)?.focus({ preventScroll: true });
    });
  });

  const openPost = useLastCallback(({ chat, message, key }: ChannelFeedPost) => {
    let global = getGlobal();
    if (!activeState || activeState.accountId !== global.currentUserId || global.passcode?.isScreenLocked) return false;

    const currentChat = selectChat(global, chat.id) || chat;
    if (!canReadChannelFeedChat(currentChat) || !canReadChannelFeedMessage(message)) {
      if (unavailable) getActions().showNotification({ message: unavailable });
      return false;
    }

    if (!selectChat(global, chat.id) || (currentChat.isMin && !chat.isMin)) {
      global = addChats(global, { [chat.id]: { ...currentChat, ...chat } });
      setGlobal(global);
    }

    setState({ ...activeState, view: 'post', returnPostKey: key });
    getActions().focusMessage({ chatId: chat.id, messageId: message.id });
    requestNextMutation(() => document.getElementById(CHANNEL_FEED_RETURN_ID)?.focus({ preventScroll: true }));
    return true;
  });

  const returnToFeed = useLastCallback(() => {
    if (activeState) setState({ ...activeState, view: 'feed' });
  });

  return {
    activeState,
    openFeed,
    closeFeed,
    openPost,
    returnToFeed,
  };
}
