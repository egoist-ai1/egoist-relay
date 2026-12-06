import type { ApiMessage } from '../../api/types';
import type { TranslatedMessage, TranslationTone } from '../../types';
import type { GlobalState } from '../types';

import { getTranslationCacheKey } from '../../util/keys/translationKey';
import { selectRequestedChatTranslationLanguage, selectRequestedChatTranslationTone } from '../selectors/chats';
import { selectRequestedMessageTranslationLanguage } from '../selectors/messages';

const RETRY_DELAY = 1000;
const MAX_ATTEMPTS = 3;

const SERVER_PAUSES = new Map<string, number>();

export function canRequestMessageTranslation(
  global: GlobalState, message: ApiMessage, toLanguageCode: string, tone?: TranslationTone,
) {
  const { chatId, id } = message;
  const chatLanguage = selectRequestedChatTranslationLanguage(global, chatId);
  const currentKey = chatLanguage
    ? getTranslationCacheKey(chatLanguage, selectRequestedChatTranslationTone(global, chatId))
    : selectRequestedMessageTranslationLanguage(global, chatId, id);

  return currentKey === getTranslationCacheKey(toLanguageCode, tone) && (!chatLanguage || !message.isOutgoing);
}

export function getServerTranslationPause(accountId: string) {
  const until = SERVER_PAUSES.get(accountId);
  if (until && until > Date.now()) return until;
  SERVER_PAUSES.delete(accountId);
  return 0;
}

export function pauseServerTranslation(accountId: string, until: number) {
  SERVER_PAUSES.set(accountId, Math.max(getServerTranslationPause(accountId), until));
}

export function getMessageTranslationRetryAt(
  translation: TranslatedMessage | undefined, retryAfter: number | undefined, now: number,
) {
  if (retryAfter === undefined || (translation?.attempts || 0) >= MAX_ATTEMPTS) return undefined;
  return now + Math.max(RETRY_DELAY * (translation?.attempts || 1), retryAfter);
}
