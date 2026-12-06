import { getActions, getGlobal, setGlobal } from '../global';

import type {
  ApiChat, ApiMessage, ApiPeer, ApiPeerReaction,
  ApiPhoneCall, ApiUser,
} from '../api/types';
import type { GlobalState } from '../global/types';
import { ApiMediaFormat, MAIN_THREAD_ID } from '../api/types';

import { APP_NAME, DEBUG, IS_TEST } from '../config';
import {
  getChatAvatarHash,
  getChatTitle,
  getMessageRecentReaction,
  getUserFullName,
} from '../global/helpers';
import {
  getIsChatMuted,
  getIsChatSilent,
  getShouldIgnoreNotificationMute,
  getShouldShowMessagePreview,
  mergeNotifySettings,
} from '../global/helpers/notifications';
import { getMessageSenderName } from '../global/helpers/peers';
import {
  selectChat,
  selectCurrentMessageList,
  selectCustomEmoji,
  selectIsChatWithSelf,
  selectNotifyDefaults,
  selectNotifyException,
  selectPeer,
  selectSender,
  selectSettingsKeys,
  selectTopicFromMessage,
} from '../global/selectors';
import { selectThreadIdFromMessage, selectThreadReadState } from '../global/selectors/threads';
import { callApi } from '../api/gramjs';
import { IS_TAURI } from './browser/globalEnvironment';
import { IS_SERVICE_WORKER_SUPPORTED, IS_TOUCH_ENV, IS_WINDOWS } from './browser/windowEnvironment';
import jsxToHtml from './element/jsxToHtml';
import { buildMessageKey, isLocalMessageId, type MessageKey } from './keys/messageKey';
import { buildCollectionByKey } from './iteratees';
import { getTranslationFn } from './localization';
import * as mediaLoader from './mediaLoader';
import { oldTranslate } from './oldLangProvider';
import { debounce } from './schedulers';
import { getServerTime } from './serverTime';

import MessageSummary from '../components/common/MessageSummary';
import LimitedMap from './primitives/LimitedMap';

function getDeviceToken(subscription: PushSubscription) {
  const data = subscription.toJSON();
  return JSON.stringify({
    endpoint: data.endpoint,
    keys: data.keys,
  });
}

function checkIfPushSupported() {
  if (!IS_SERVICE_WORKER_SUPPORTED || IS_TAURI) return false;

  if (!('showNotification' in ServiceWorkerRegistration.prototype)) {
    if (DEBUG) {
      // eslint-disable-next-line no-console
      console.warn('[PUSH] Push notifications aren\'t supported.');
    }
    return false;
  }

  // If permission is denied, it is blocked until the user manually changes their settings
  if (Notification.permission === 'denied') {
    if (DEBUG) {
      // eslint-disable-next-line no-console
      console.warn('[PUSH] The user has blocked push notifications.');
    }
    return false;
  }

  // Check if push messaging is supported
  if (!('PushManager' in window)) {
    if (DEBUG) {
      // eslint-disable-next-line no-console
      console.warn('[PUSH] Push messaging isn\'t supported.');
    }
    return false;
  }

  return true;
}

export function shouldUseDesktopNotices() {
  return IS_TAURI && IS_WINDOWS;
}

export function checkIfNotificationsSupported() {
  if (shouldUseDesktopNotices()) return true;

  // Let's check if the browser supports notifications
  if (!('Notification' in window)) {
    if (DEBUG) {
      // eslint-disable-next-line no-console
      console.warn('[PUSH] This browser does not support desktop notification');
    }
    return false;
  }

  if (Notification.permission === 'denied') {
    if (DEBUG) {
      // eslint-disable-next-line no-console
      console.warn('[PUSH] The user has blocked push notifications.');
    }
    return false;
  }
  return true;
}

const expirationTime = 12 * 60 * 60 * 1000; // 12 hours
// Notification id is removed from soundPlayed cache after 3 seconds
const soundPlayedDelay = 3 * 1000;
const MAX_TOAST_AVATAR_BYTES = 90 * 1024;
const TOAST_AVATAR_WAIT_MS = 200;
const LOCKED_DUPLICATE_WINDOW_MS = 4000;
const MAX_RECENT_LOCKED_NOTICES = 128;
const recentLockedNotices = new LimitedMap<MessageKey, { expiresAt: number }>(MAX_RECENT_LOCKED_NOTICES);
const soundPlayedIds = new Set<string>();
const notificationSound = new Audio('./notification.mp3');
notificationSound.setAttribute('mozaudiochannel', 'notification');

export async function playNotifySound(id?: string, volume?: number) {
  if (id !== undefined && soundPlayedIds.has(id)) return;
  const { notificationSoundVolume } = selectSettingsKeys(getGlobal());
  const currentVolume = volume ? volume / 10 : notificationSoundVolume / 10;
  if (currentVolume === 0) return;
  notificationSound.volume = currentVolume;
  if (id !== undefined) {
    notificationSound.addEventListener('ended', () => {
      soundPlayedIds.add(id);
    }, { once: true });

    setTimeout(() => {
      soundPlayedIds.delete(id);
    }, soundPlayedDelay);
  }

  try {
    await notificationSound.play();
  } catch (error) {
    if (DEBUG) {
      // eslint-disable-next-line no-console
      console.warn('[PUSH] Unable to play notification sound');
    }
  }
}

export const playNotifySoundDebounced = debounce(playNotifySound, 1000, true, false);

function checkIfShouldResubscribe(subscription: PushSubscription | null) {
  const global = getGlobal();
  if (!global.push || !subscription) return true;
  if (getDeviceToken(subscription) !== global.push.deviceToken) return true;
  return Date.now() - global.push.subscribedAt > expirationTime;
}

export async function requestPermission() {
  if (shouldUseDesktopNotices()) return true;

  if (IS_TAURI) {
    const tauriPlugin = await import('@tauri-apps/plugin-notification');
    const tauriPermissionGranted = await tauriPlugin.isPermissionGranted();

    if (!tauriPermissionGranted) {
      const permission = await tauriPlugin.requestPermission();

      return permission === 'granted';
    }

    return true;
  }

  if (!('Notification' in window)) {
    return false;
  }
  let permission = Notification.permission;
  if (!['granted', 'denied'].includes(permission)) {
    permission = await Notification.requestPermission();
  }
  return permission === 'granted';
}

async function unsubscribeFromPush(subscription: PushSubscription | null) {
  const { deleteDeviceToken } = getActions();
  if (subscription) {
    try {
      const deviceToken = getDeviceToken(subscription);
      await callApi('unregisterDevice', deviceToken);
      await subscription.unsubscribe();
      deleteDeviceToken();
      return;
    } catch (error) {
      if (DEBUG) {
        // eslint-disable-next-line no-console
        console.log('[PUSH] Unable to unsubscribe from push.', error);
      }
    }
  }
  const global = getGlobal();
  if (global.push) {
    await callApi('unregisterDevice', global.push.deviceToken);
    deleteDeviceToken();
  }
}

export async function unsubscribe() {
  if (!checkIfPushSupported()) return;
  const serviceWorkerRegistration = await navigator.serviceWorker.ready;
  const subscription = await serviceWorkerRegistration.pushManager.getSubscription();
  await unsubscribeFromPush(subscription);
}

// Load custom emoji from the api if it's not cached already
async function loadCustomEmoji(id: string) {
  let global = getGlobal();
  if (selectCustomEmoji(global, id)) return;
  const customEmoji = await callApi('fetchCustomEmoji', {
    documentId: [id],
  });
  if (!customEmoji) return;
  global = getGlobal();
  global = {
    ...global,
    customEmojis: {
      ...global.customEmojis,
      byId: {
        ...global.customEmojis.byId,
        ...buildCollectionByKey(customEmoji, 'id'),
      },
    },
  };
  setGlobal(global);
}

let isSubscriptionFailed = false;
export function checkIfOfflinePushFailed() {
  return shouldUseDesktopNotices() || isSubscriptionFailed;
}

export async function subscribe() {
  const { setDeviceToken, updateWebNotificationSettings } = getActions();
  let hasWebNotifications = false;
  let hasPushNotifications = false;
  if (!checkIfPushSupported()) {
    // Ask for notification permissions only if service worker notifications are not supported
    // As pushManager.subscribe automatically triggers permission popup
    hasWebNotifications = await requestPermission();
    updateWebNotificationSettings({
      hasWebNotifications,
      hasPushNotifications,
    });
    return;
  }
  const serviceWorkerRegistration = await navigator.serviceWorker.ready;
  let subscription = await serviceWorkerRegistration.pushManager.getSubscription();
  if (!checkIfShouldResubscribe(subscription)) return;
  await unsubscribeFromPush(subscription);
  try {
    subscription = await serviceWorkerRegistration.pushManager.subscribe({
      userVisibleOnly: true,
    });
    const deviceToken = getDeviceToken(subscription);
    if (DEBUG) {
      // eslint-disable-next-line no-console
      console.log('[PUSH] Received push subscription: ', deviceToken);
    }
    await callApi('registerDevice', deviceToken);
    setDeviceToken({ token: deviceToken });
    hasPushNotifications = true;
    hasWebNotifications = true;
  } catch (error: any) {
    if (Notification.permission === 'denied') {
      // The user denied the notification permission which
      // means we failed to subscribe and the user will need
      // to manually change the notification permission to
      // subscribe to push messages
      if (DEBUG) {
        // eslint-disable-next-line no-console
        console.warn('[PUSH] The user has blocked push notifications.');
      }
    } else {
      // A problem occurred with the subscription, this can
      // often be down to an issue or lack of the gcm_sender_id
      // and / or gcm_user_visible_only
      if (DEBUG) {
        // eslint-disable-next-line no-console
        console.log('[PUSH] Unable to subscribe to push.', error);
      }
      // Request permissions and fall back to local notifications
      // if pushManager.subscribe was aborted due to invalid VAPID key.
      if ([DOMException.ABORT_ERR, DOMException.NOT_SUPPORTED_ERR].includes(error.code)) {
        isSubscriptionFailed = true;
        hasWebNotifications = await requestPermission();
      }
    }
  }
  updateWebNotificationSettings({
    hasWebNotifications,
    hasPushNotifications,
  });
}

function checkIfShouldNotify(global: GlobalState, chat: ApiChat, message: ApiMessage, isReaction: boolean) {
  const notifyDefaults = selectNotifyDefaults(global);
  const notifyException = getChatNotifyException(global, chat);
  const isChatMuted = getIsChatMuted(chat, notifyDefaults, notifyException);
  const topic = selectTopicFromMessage(global, message);
  const topicMutedUntil = topic?.notifySettings.mutedUntil;
  const isMuted = topicMutedUntil === undefined ? isChatMuted : topicMutedUntil > getServerTime();
  const shouldNotifyAboutPinnedMessages = global.settings.byKey.shouldNotifyAboutPinnedMessages;
  const shouldIgnoreMute = getShouldIgnoreNotificationMute(message, shouldNotifyAboutPinnedMessages);

  const isPinMessage = message.content?.action?.type === 'pinMessage';
  const shouldSkipPinnedMessageNotification = isPinMessage && !shouldNotifyAboutPinnedMessages;
  const shouldNotifyAboutMessage = message.content?.action?.type !== 'phoneCall';
  const useDesktopNotices = shouldUseDesktopNotices();
  const isNewPrivateMessage = useDesktopNotices && chat.type === 'chatTypePrivate' && !isReaction
    && !message.isOutgoing && !isLocalMessageId(message.id) && !message.content?.action;
  if (shouldSkipPinnedMessageNotification || (isMuted && !shouldIgnoreMute) || !shouldNotifyAboutMessage
    || chat.isNotJoined || (!chat.isListed && !isNewPrivateMessage)
    || selectIsChatWithSelf(global, chat.id)) {
    return false;
  }
  if (useDesktopNotices) return !chat.isForbidden && (isReaction || !checkIfMessageWasRead(global, chat, message));

  // On touch devices show notifications when chat is not active
  if (IS_TOUCH_ENV) {
    const {
      chatId,
      type,
    } = selectCurrentMessageList(global) || {};
    return !(chatId === chat.id && type === 'thread');
  }
  // On desktop show notifications when window is not focused
  return !document.hasFocus();
}

function checkIfMessageWasRead(global: GlobalState, chat: ApiChat, message: ApiMessage) {
  const threadId = selectThreadIdFromMessage(global, message);
  const readState = selectThreadReadState(global, chat.id, threadId);
  if (readState?.lastReadInboxMessageId !== undefined && message.id <= readState.lastReadInboxMessageId) {
    return true;
  }

  if (chat.isForum || threadId === MAIN_THREAD_ID) return false;
  const mainReadState = selectThreadReadState(global, chat.id, MAIN_THREAD_ID);
  return mainReadState?.lastReadInboxMessageId !== undefined && message.id <= mainReadState.lastReadInboxMessageId;
}

function getIsMessageNotificationSilent(global: GlobalState, chat: ApiChat, message: ApiMessage) {
  const topicHasSound = selectTopicFromMessage(global, message)?.notifySettings.hasSound;
  return topicHasSound === undefined
    ? getIsChatSilent(chat, selectNotifyDefaults(global), getChatNotifyException(global, chat))
    : !topicHasSound;
}

function getNotificationPreview(
  global: GlobalState, chat: ApiChat, message: ApiMessage, reaction?: ApiPeerReaction,
) {
  const topicPreview = shouldUseDesktopNotices()
    ? selectTopicFromMessage(global, message)?.notifySettings.shouldShowPreviews
    : undefined;
  const showPreview = !global.passcode.isScreenLocked && (topicPreview
    ?? getShouldShowMessagePreview(chat, selectNotifyDefaults(global), getChatNotifyException(global, chat)));
  const sender = showPreview
    ? (reaction ? selectPeer(global, reaction.peerId) : selectSender(global, message))
    : undefined;
  return { showPreview, sender, avatarPeer: sender || chat };
}

function getNotificationContent(global: GlobalState, chat: ApiChat, message: ApiMessage, reaction?: ApiPeerReaction) {
  const { isScreenLocked } = global.passcode;
  const isSelf = chat.id === global.currentUserId;
  const lang = getTranslationFn();
  const useDesktopNotices = shouldUseDesktopNotices();
  const { showPreview, sender, avatarPeer } = getNotificationPreview(global, chat, message, reaction);
  const senderName = sender ? getMessageSenderName(lang, chat.id, sender) : undefined;
  let body: string;
  if (showPreview) {
    let summary = jsxToHtml(<span><MessageSummary message={message} /></span>)[0].textContent || '';

    if (reaction) {
      const emoji = getReactionEmoji(reaction);
      summary = oldTranslate('PushReactText', [emoji, summary]);
    }

    body = senderName && !useDesktopNotices ? `${senderName}: ${summary}` : summary;
  } else {
    body = lang('NotificationMessageTextHidden');
  }

  let title = isScreenLocked ? APP_NAME : (useDesktopNotices && senderName) || getChatTitle(oldTranslate, chat, isSelf);

  if (message.isSilent && !useDesktopNotices) {
    title += ' 🔕';
  }

  return { title, body, avatarPeer, showPreview };
}

async function getAvatar(chat: ApiPeer) {
  const imageHash = getChatAvatarHash(chat);
  if (!imageHash) return undefined;
  let mediaData = mediaLoader.getFromMemory(imageHash);
  if (!mediaData) {
    await mediaLoader.fetch(imageHash, ApiMediaFormat.BlobUrl);
    mediaData = mediaLoader.getFromMemory(imageHash);
  }
  return mediaData;
}

function getReactionEmoji(reaction: ApiPeerReaction) {
  let emoji;
  if (reaction.reaction.type === 'emoji') {
    emoji = reaction.reaction.emoticon;
  }

  if (reaction.reaction.type === 'custom') {
    emoji = selectCustomEmoji(getGlobal(), reaction.reaction.documentId)?.emoji;
  }
  return emoji || '❤️';
}

async function encodeDesktopNoticeAvatar(avatar?: string) {
  if (!avatar?.startsWith(`blob:${window.location.origin}/`)) return undefined;

  try {
    const blob = await (await fetch(avatar)).blob();
    if (blob.size > MAX_TOAST_AVATAR_BYTES || !/^image\/(?:png|jpeg|gif|webp)$/.test(blob.type)) return undefined;
    return await new Promise<string | undefined>((resolve) => {
      const reader = new FileReader();
      reader.addEventListener('load', () => resolve(reader.result as string), { once: true });
      reader.addEventListener('error', () => resolve(undefined), { once: true });
      reader.addEventListener('abort', () => resolve(undefined), { once: true });
      reader.readAsDataURL(blob);
    });
  } catch {
    return undefined;
  }
}

async function getDesktopNoticeAvatar(peer: ApiPeer) {
  if (document.hidden) {
    const imageHash = getChatAvatarHash(peer);
    return imageHash ? encodeDesktopNoticeAvatar(mediaLoader.getFromMemory(imageHash)) : undefined;
  }

  let timeout: number | undefined;
  try {
    return await Promise.race([
      getAvatar(peer).then(encodeDesktopNoticeAvatar),
      new Promise<undefined>((resolve) => {
        timeout = window.setTimeout(resolve, TOAST_AVATAR_WAIT_MS);
      }),
    ]);
  } catch {
    return undefined;
  } finally {
    window.clearTimeout(timeout);
  }
}

async function showDesktopNotice(
  peer: ApiPeer,
  target: { chatId?: string; messageId?: number },
  getContent: (global: GlobalState) => {
    title: string; body: string; avatarPeer?: ApiPeer; isSilent: boolean;
  } | undefined,
  duplicateKey?: MessageKey,
) {
  const wasLocked = getGlobal().passcode.isScreenLocked;
  try {
    const [{ invoke }, icon] = await Promise.all([
      import('@tauri-apps/api/core'),
      wasLocked ? undefined : getDesktopNoticeAvatar(peer),
    ]);
    const global = getGlobal();
    const isScreenLocked = wasLocked || global.passcode.isScreenLocked;
    const { hasWebNotifications, notificationSoundVolume } = selectSettingsKeys(global);
    if (!hasWebNotifications) return;

    const content = getContent(global);
    if (!content) return;
    const { title, body, avatarPeer, isSilent } = content;
    const canShowAvatar = !isScreenLocked && avatarPeer?.id === peer.id
      && getChatAvatarHash(avatarPeer) === getChatAvatarHash(peer);
    const lockedDuplicateKey = isScreenLocked ? duplicateKey : undefined;
    const reservation = lockedDuplicateKey ? reserveLockedNotice(lockedDuplicateKey) : undefined;
    if (lockedDuplicateKey && !reservation) return;

    let delivered = false;
    try {
      delivered = await invoke<boolean>('relay_lagom_telegram_notice', {
        notice: {
          title: isScreenLocked ? 'Telegram' : title,
          body: isScreenLocked ? getTranslationFn()('NotificationMessageTextHidden') : body,
          icon: canShowAvatar ? icon : undefined,
          volume: notificationSoundVolume,
          isSilent,
          target: isScreenLocked ? {} : target,
        },
      });
    } finally {
      if (!delivered && lockedDuplicateKey && recentLockedNotices.get(lockedDuplicateKey) === reservation) {
        recentLockedNotices.delete(lockedDuplicateKey);
      }
    }
    if (!delivered && DEBUG) {
      // eslint-disable-next-line no-console
      console.warn('[LagomAlerts] Desktop notice was not accepted');
    }
  } catch {
    if (DEBUG) {
      // eslint-disable-next-line no-console
      console.warn('[LagomAlerts] Desktop notification unavailable');
    }
  }
}

function reserveLockedNotice(key: MessageKey) {
  // Ключ остаётся в WebView, пока у скрытого уведомления нет цели в IPC
  const now = performance.now();
  recentLockedNotices.forEach(({ expiresAt }, seenKey) => {
    if (expiresAt <= now) recentLockedNotices.delete(seenKey);
  });
  if (recentLockedNotices.has(key)) return undefined;

  const reservation = { expiresAt: now + LOCKED_DUPLICATE_WINDOW_MS };
  recentLockedNotices.set(key, reservation);
  return reservation;
}

export async function notifyAboutCall({
  call, user,
}: {
  call: ApiPhoneCall; user: ApiUser;
}) {
  const { hasWebNotifications } = selectSettingsKeys(getGlobal());
  if (!hasWebNotifications) return;
  const incomingCall = oldTranslate('VoipIncoming');
  if (shouldUseDesktopNotices()) {
    const name = getUserFullName(user);
    await showDesktopNotice(user, {}, () => ({
      title: name || incomingCall,
      body: name ? incomingCall : '',
      avatarPeer: user,
      isSilent: false,
    }));
    return;
  }

  if (document.hasFocus()) return;
  const areNotificationsSupported = checkIfNotificationsSupported();
  if (!areNotificationsSupported) return;

  const avatar = getGlobal().passcode.isScreenLocked ? undefined : await getAvatar(user);
  const { isScreenLocked } = getGlobal().passcode;
  const icon = isScreenLocked ? undefined : avatar;
  const body = isScreenLocked ? getTranslationFn()('NotificationMessageTextHidden') : (getUserFullName(user) || '');
  if (IS_TAURI && getGlobal().passcode.isScreenLocked) return;

  const options: NotificationOptions = {
    body,
    icon,
    badge: icon,
    tag: `call_${call.id}`,
  };

  if ('vibrate' in navigator) {
    // @ts-ignore
    options.vibrate = [200, 100, 200];
  }

  const notification = new Notification(incomingCall, options);

  notification.onclick = () => {
    notification.close();
    if (window.focus) {
      window.focus();
    }
  };
}

export async function notifyAboutMessage({
  chat,
  message,
  isReaction = false,
}: { chat: ApiChat; message: ApiMessage; isReaction?: boolean }) {
  const global = getGlobal();
  const { hasWebNotifications } = selectSettingsKeys(global);
  if (!checkIfShouldNotify(global, chat, message, isReaction)) return;
  const useDesktopNotices = shouldUseDesktopNotices();

  const areNotificationsSupported = checkIfNotificationsSupported();
  if (!hasWebNotifications || !areNotificationsSupported) {
    if (!message.isSilent && !isReaction && !IS_TAURI && !getIsMessageNotificationSilent(global, chat, message)) {
      // Only play sound if web notifications are disabled
      playNotifySoundDebounced(String(message.id) || chat.id);
    }

    return;
  }
  if (!message.id) return;

  const activeReaction = getMessageRecentReaction(message);
  // Do not notify about reactions on messages that are not outgoing
  if (isReaction && !activeReaction) return;

  if (useDesktopNotices) {
    const { avatarPeer, showPreview } = getNotificationPreview(global, chat, message, activeReaction);
    await showDesktopNotice(avatarPeer, {
      chatId: chat.id,
      messageId: message.id,
    }, (latestGlobal) => {
      const latestChat = selectChat(latestGlobal, chat.id) || chat;
      if (!checkIfShouldNotify(latestGlobal, latestChat, message, isReaction)) return undefined;
      const content = getNotificationContent(latestGlobal, latestChat, message, activeReaction);
      const isSilent = Boolean(isReaction || message.isSilent)
        || getIsMessageNotificationSilent(latestGlobal, latestChat, message);
      return {
        ...content,
        avatarPeer: showPreview && !content.showPreview ? undefined : content.avatarPeer,
        isSilent,
      };
    }, isReaction ? undefined : buildMessageKey(chat.id, message.id));
    return;
  }

  const isSilent = getIsMessageNotificationSilent(global, chat, message);
  if (isReaction && activeReaction?.reaction.type === 'custom') {
    await loadCustomEmoji(activeReaction.reaction.documentId);
  }

  const avatar = getGlobal().passcode.isScreenLocked ? undefined : await getAvatar(chat);
  const icon = getGlobal().passcode.isScreenLocked ? undefined : avatar;

  const {
    title,
    body,
  } = getNotificationContent(getGlobal(), chat, message, activeReaction);

  if (IS_TAURI && getGlobal().passcode.isScreenLocked) return;

  if (checkIfPushSupported()) {
    if (navigator.serviceWorker?.controller) {
      // notify service worker about new message notification
      navigator.serviceWorker.controller.postMessage({
        type: 'showMessageNotification',
        payload: {
          title,
          body,
          icon,
          chatId: chat.id,
          messageId: message.id,
          shouldReplaceHistory: true,
          isSilent: isSilent || message.isSilent,
          reaction: activeReaction?.reaction,
        },
      });
    }
  } else {
    const dispatch = getActions();
    const options: NotificationOptions = {
      body,
      icon,
      badge: icon,
      tag: String(message.id),
    };

    if ('vibrate' in navigator) {
      // @ts-ignore
      options.vibrate = [200, 100, 200];
    }

    const notification = new Notification(title, options);

    notification.onclick = () => {
      notification.close();
      dispatch.focusMessage({
        chatId: chat.id,
        messageId: message.id,
        shouldReplaceHistory: true,
      });
      if (window.focus) {
        window.focus();
      }
    };

    // Play sound when notification is displayed
    notification.onshow = () => {
      // TODO Update when reaction badges are implemented
      if (isSilent || isReaction || message.isSilent || IS_TAURI) return;
      playNotifySoundDebounced(String(message.id) || chat.id);
    };
  }
}

export function closeMessageNotifications(payload: { chatId: string; lastReadInboxMessageId?: number }) {
  if (IS_TEST || !navigator.serviceWorker?.controller) return;
  navigator.serviceWorker.controller.postMessage({
    type: 'closeMessageNotifications',
    payload,
  });
}

function getChatNotifyException(global: GlobalState, chat: ApiChat) {
  const chatNotifyException = selectNotifyException(global, chat.id);
  const communityNotifyException = chat.linkedCommunityId
    ? selectNotifyException(global, chat.linkedCommunityId)
    : undefined;

  return mergeNotifySettings(communityNotifyException, chatNotifyException);
}

// Notify service worker that client is fully loaded
export function notifyClientReady() {
  if (!navigator.serviceWorker?.controller) return;
  navigator.serviceWorker.controller.postMessage({
    type: 'clientReady',
  });
}
