import { addActionHandler } from '../../../global';

import type { ApiChat, ApiUpdate } from '../../../api/types';
import type { ActionReturnType } from '../../../global/types';

import { selectChat } from '../../../global/selectors';

type Listener = (update: ApiUpdate, chat?: ApiChat) => void;
const listeners = new Map<Listener, string>();

addActionHandler('apiUpdate', (global, _actions, update): ActionReturnType => {
  if (!listeners.size) return;
  const type = update['@type'];
  const chatId = type === 'newMessage' ? update.chatId
    : type === 'updateChatJoin' || type === 'updateChatLeave' ? update.id : undefined;
  const chat = chatId ? selectChat(global, chatId) : undefined;
  for (const [listener, accountId] of listeners) {
    if (accountId === global.currentUserId && !global.passcode?.isScreenLocked) listener(update, chat);
  }
});

export function subscribeToFeedUpdates(accountId: string, listener: Listener) {
  listeners.set(listener, accountId);
  return () => {
    listeners.delete(listener);
  };
}
