import { useEffect } from '../../../../lib/teact/teact';
import { getActions, getGlobal } from '../../../../global';

import type { ChatTranslatedMessages, TranslationTone } from '../../../../types';

import { getTranslationCacheKey, parseTranslationCacheKey } from '../../../../util/keys/translationKey';
import { throttle } from '../../../../util/schedulers';

const MESSAGE_LIMIT_PER_REQUEST = 20;
const THROTTLE_DELAY = 500;
const MAX_TIMEOUT = 2 ** 31 - 1;
const PENDING_TRANSLATIONS = new Map<string, Map<string, Set<number>>>();
let queuedAccountId: string | undefined;

export default function useMessageTranslation(
  chatTranslations: ChatTranslatedMessages | undefined,
  chatId?: string,
  messageId?: number,
  requestedLanguageCode?: string,
  tone?: TranslationTone,
  isConnected?: boolean,
) {
  const cacheKey = requestedLanguageCode ? getTranslationCacheKey(requestedLanguageCode, tone) : undefined;
  const messageTranslation = cacheKey && messageId
    ? chatTranslations?.byLangCode[cacheKey]?.[messageId] : undefined;

  const { isPending, text, retryAt } = messageTranslation || {};

  useEffect(() => {
    if (!chatId || !messageId || !requestedLanguageCode || !isConnected || text
      || isPending || (isPending === false && retryAt === undefined)) return undefined;

    let timeout: number | undefined;
    const enqueueWhenReady = () => {
      const wait = (retryAt || 0) - Date.now();
      if (wait > 0) {
        timeout = window.setTimeout(enqueueWhenReady, Math.min(wait, MAX_TIMEOUT));
        return;
      }
      addPendingTranslation(chatId, messageId, requestedLanguageCode, tone);
    };
    enqueueWhenReady();
    return () => clearTimeout(timeout);
  }, [chatId, text, isPending, retryAt, messageId, requestedLanguageCode, tone, isConnected]);

  if (!chatId || !messageId) {
    return {
      isPending: false,
      translatedText: undefined,
    };
  }

  return {
    isPending,
    translatedText: text,
  };
}

const throttledProcessPending = throttle(processPending, THROTTLE_DELAY, false);

function processPending() {
  if (getGlobal().currentUserId !== queuedAccountId) {
    PENDING_TRANSLATIONS.clear();
    return;
  }

  const { translateMessages } = getActions();
  let hasUnprocessed = false;

  PENDING_TRANSLATIONS.forEach((chats, cacheKey) => {
    const { languageCode, tone } = parseTranslationCacheKey(cacheKey);

    chats.forEach((messageIds, chatId) => {
      const messageIdsToTranslate = Array.from(messageIds).slice(0, MESSAGE_LIMIT_PER_REQUEST);

      if (messageIdsToTranslate.length < messageIds.size) {
        hasUnprocessed = true;
      }

      translateMessages({ chatId, messageIds: messageIdsToTranslate, toLanguageCode: languageCode, tone });

      messageIdsToTranslate.forEach((id) => messageIds.delete(id));
      if (!messageIds.size) chats.delete(chatId);
    });
    if (!chats.size) PENDING_TRANSLATIONS.delete(cacheKey);
  });

  if (hasUnprocessed) {
    throttledProcessPending();
  }
}

function addPendingTranslation(
  chatId: string,
  messageId: number,
  toLanguageCode: string,
  tone?: TranslationTone,
) {
  const { currentUserId } = getGlobal();
  if (!currentUserId) return;
  if (currentUserId !== queuedAccountId) {
    PENDING_TRANSLATIONS.clear();
    queuedAccountId = currentUserId;
  }

  const cacheKey = getTranslationCacheKey(toLanguageCode, tone);
  const languageTranslations = PENDING_TRANSLATIONS.get(cacheKey) || new Map<string, Set<number>>();
  const messageIds = languageTranslations.get(chatId) || new Set<number>();
  messageIds.add(messageId);
  languageTranslations.set(chatId, messageIds);
  PENDING_TRANSLATIONS.set(cacheKey, languageTranslations);

  throttledProcessPending();
}
