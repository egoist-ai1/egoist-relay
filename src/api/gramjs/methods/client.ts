import {
  Api as GramJs,
  errors,
  sessions,
  type Update,
} from '../../../lib/gramjs';
import type { TwoFaParams } from '../../../lib/gramjs/client/2fa';
import TelegramClient from '../../../lib/gramjs/client/TelegramClient';
import { isApiIdRejectedError, RPCError } from '../../../lib/gramjs/errors';
import { Logger as GramJsLogger } from '../../../lib/gramjs/extensions/index';
import { backoffDelay, routeHealth, sleepUntilOnline } from '../../../lib/gramjs/network/connectionPolicy';

import type { ThreadId } from '../../../types';
import type {
  ApiInitialArgs,
  ApiOnProgress,
  ApiSessionData,
} from '../../types';
import { ApiMediaFormat } from '../../types';

import {
  APP_CODE_NAME,
  DEBUG, DEBUG_GRAMJS, IS_TEST, LANG_PACK, TELEGRAM_API_HASH, TELEGRAM_API_ID, UPLOAD_WORKERS,
} from '../../../config';
import { pause } from '../../../util/schedulers';
import { buildWebPage } from '../apiBuilders/messageContent';
import {
  buildApiMessage,
  setMessageBuilderCurrentUserId,
} from '../apiBuilders/messages';
import { buildApiPeerId } from '../apiBuilders/peers';
import { buildApiStory } from '../apiBuilders/stories';
import { buildApiUser, buildApiUserFullInfo } from '../apiBuilders/users';
import {
  buildInputChannelFromLocalDb,
  buildInputPeerFromLocalDb,
  buildInputUserFromLocalDb,
  DEFAULT_PRIMITIVES,
  getEntityTypeById,
} from '../gramjsBuilders';
import {
  addDocumentToLocalDb,
  addSavedMusicRepairInfo,
  addStoryToLocalDb, addUserToLocalDb,
  addWebPageMediaToLocalDb,
} from '../helpers/localDb';
import {
  buildApiError,
  isResponseUpdate, log,
} from '../helpers/misc';
import localDb, { clearLocalDb, type RepairInfo } from '../localDb';
import { sendApiUpdate } from '../updates/apiUpdateEmitter';
import { processAndUpdateEntities, processMessageAndUpdateThreadInfo } from '../updates/entityProcessor';
import {
  getDifference,
  init as initUpdatesManager,
  processUpdate,
  requestChannelDifference as requestChannelDifferenceFromUpdates,
  reset as resetUpdatesManager,
  setOpenedChannelIds as setOpenedChannelIdsInUpdates,
  stop as stopUpdatesManager,
  updateChannelState,
} from '../updates/updateManager';
import {
  onAuthError,
  onAuthReady,
  onCurrentUserUpdate,
  onPasskeyOption,
  onRequestCode,
  onRequestPassword,
  onRequestPhoneNumber,
  onRequestQrCode,
  onRequestRegistration,
  onWaitForQrCode,
  onWebAuthTokenFailed,
} from './auth';
import downloadMediaWithClient, { parseMediaUrl } from './media';
import { deriveResearchAccountRef } from './researchSupport';

import { ChatAbortController } from '../ChatAbortController';

const DEFAULT_USER_AGENT = 'Unknown UserAgent';
const DEFAULT_PLATFORM = 'Unknown platform';
const SAVED_AUTH_BACKOFF = { baseMs: 500, capMs: 40_000 };
const SAVED_AUTH_MAX_BACKOFF_STEP = 7;
const SAVED_AUTH_WAIT_SLICE = 60_000;
const REVOKED_SESSION_ERRORS = new Set([
  'AUTH_KEY_INVALID', 'AUTH_KEY_UNREGISTERED', 'SESSION_EXPIRED', 'SESSION_REVOKED',
  'USER_DEACTIVATED', 'USER_DEACTIVATED_BAN',
]);

GramJsLogger.setLevel(DEBUG_GRAMJS ? 'debug' : 'warn');

const gramJsUpdateEventBuilder = { build: (update: Update) => update };

const CHAT_ABORT_CONTROLLERS = new Map<string, ChatAbortController>();
const ABORT_CONTROLLERS = new Map<string, AbortController>();
const RESEARCH_ABORT_CONTROLLERS = new Map<string, AbortController>();

let client: TelegramClient;
let apiIdRejection: { client: TelegramClient; error: RPCError } | undefined;
let currentUserId: string | undefined;
// accountRef устойчив для одного аккаунта (производный от userId, см. fetchCurrentUser), пока пользователь неизвестен — случайный
// и в статусе «ready» не участвует. accountEpoch — сессия клиента: меняется при каждом подключении и не обнуляет регулятор демона.
let researchAccountRef: string = crypto.randomUUID();
let researchAccountEpoch = crypto.randomUUID();

export async function init(
  initialArgs: ApiInitialArgs, onConnected?: NoneToVoidFunction,
): Promise<'apiIdRejected' | void> {
  invalidateResearchAccount();
  const activeEpoch = researchAccountEpoch;
  researchAccountRef = crypto.randomUUID();
  currentUserId = undefined;
  if (DEBUG) {
    // eslint-disable-next-line no-console
    console.log('>>> START INIT API');
  }

  const {
    userAgent, platform, sessionData, isWebmSupported, maxBufferSize, webAuthToken, dcId,
    mockScenario, shouldForceHttpTransport, shouldAllowHttpTransport,
    shouldDebugExportedSenders, langCode, isTestServerRequested, accountIds,
    hasPasskeySupport,
  } = initialArgs;
  const hasSavedSession = Object.values(sessionData?.keys || {}).length > 0;
  let hasVerifiedSession = false;

  const session = new sessions.CallbackSession(sessionData, (snapshot) => {
    if ((!hasSavedSession || hasVerifiedSession) && client?.session === session && !getApiIdRejection(client)) {
      onSessionUpdate(snapshot);
    }
  });

  routeHealth.setListener((route) => {
    sendApiUpdate({ '@type': 'updateConnectionRoute', route });
  });

  (self as any).isWebmSupported = isWebmSupported;

  (self as any).maxBufferSize = maxBufferSize;

  const activeClient = new TelegramClient(
    session,
    TELEGRAM_API_ID,
    TELEGRAM_API_HASH,
    {
      deviceModel: navigator.userAgent || userAgent || DEFAULT_USER_AGENT,
      systemVersion: platform || DEFAULT_PLATFORM,
      appVersion: `${APP_VERSION} ${APP_CODE_NAME}`,
      useWSS: true,
      additionalDcsDisabled: IS_TEST,
      shouldDebugExportedSenders,
      shouldForceHttpTransport,
      shouldAllowHttpTransport,
      dcId,
      langPack: LANG_PACK,
      langCode,
      systemLangCode: navigator.language,
      isTestServerRequested,
    },
  );

  const previousClient = client;
  client = activeClient;
  apiIdRejection = undefined;
  previousClient?.destroy({ shouldKeepSession: true });
  activeClient.addEventHandler((update: Update) => {
    if (activeClient === client && !getApiIdRejection(activeClient)) handleGramJsUpdate(update);
  }, gramJsUpdateEventBuilder);

  try {
    if (DEBUG) {
      log('CONNECTING');

      (self as any).invoke = invokeRequest;

      (self as any).GramJs = GramJs;
    }

    const isCurrent = () => activeClient === client && researchAccountEpoch === activeEpoch;
    let hasConnected = false;
    let attempt = 0;
    activeClient.setPingCallback(getDifference);
    while (isCurrent()) {
      try {
        await activeClient.start({
          phoneNumber: onRequestPhoneNumber,
          phoneCode: onRequestCode,
          password: onRequestPassword,
          firstAndLastNames: onRequestRegistration,
          onPasskeyOption,
          qrCode: onRequestQrCode,
          waitForQrCode: onWaitForQrCode,
          onError: onAuthError,
          initialMethod: platform === 'iOS' || platform === 'Android' ? 'phoneNumber' : 'qrCode',
          shouldThrowIfUnauthorized: hasSavedSession,
          webAuthToken,
          webAuthTokenFailed: onWebAuthTokenFailed,
          mockScenario,
          accountIds,
          hasPasskeySupport,
        }, () => {
          if (hasConnected || !isCurrent()) return;
          hasConnected = true;
          onConnected?.();
        });
        break;
      } catch (err: unknown) {
        if (!isCurrent()) return;
        if (reportApiIdRejection(activeClient, err)) return 'apiIdRejected';

        const wasDisconnected = err instanceof Error && (err.message === 'Disconnect'
          || err.message === 'Cannot send requests while disconnected');
        if (hasSavedSession && !isRevokedSessionError(err)) {
          sendApiUpdate({ '@type': 'updateConnectionState', connectionState: 'connectionStateConnecting' });
          const retryAfter = getSavedAuthRetryDelay(err, attempt);
          if (retryAfter === undefined) return;
          if (!hasConnected || wasDisconnected) activeClient.disconnect();
          if (err instanceof errors.FloodError) {
            const retryAt = Date.now() + retryAfter;
            while (isCurrent() && Date.now() < retryAt) {
              await pause(Math.min(retryAt - Date.now(), SAVED_AUTH_WAIT_SLICE));
            }
          } else {
            await sleepUntilOnline(retryAfter);
          }
          attempt = Math.min(attempt + 1, SAVED_AUTH_MAX_BACKOFF_STEP);
          continue;
        }

        if (!wasDisconnected) {
          // eslint-disable-next-line no-console
          console.error(err);
          sendApiUpdate({ '@type': 'updateConnectionState', connectionState: 'connectionStateBroken' });
        }
        return;
      }
    }

    if (!isCurrent() || getApiIdRejection(activeClient)) return;
    hasVerifiedSession = true;

    if (DEBUG) {
      // eslint-disable-next-line no-console
      console.log('>>> FINISH INIT API');
      log('CONNECTED');
    }

    onAuthReady();
    if (attempt) sendApiUpdate({ '@type': 'updateConnectionState', connectionState: 'connectionStateReady' });
    onSessionUpdate(session.getSessionData());
    sendApiUpdate({ '@type': 'updateApiReady' });

    initUpdatesManager(invokeRequest);

    void fetchCurrentUser();
    return undefined;
  } catch (err) {
    if (DEBUG) {
      log('CONNECTING ERROR', err);
    }

    throw err;
  }
}

function getSavedAuthRetryDelay(error: unknown, attempt: number) {
  if (error instanceof errors.FloodWaitError || error instanceof errors.FloodTestPhoneWaitError) {
    return Math.max(error.seconds * 1000, SAVED_AUTH_BACKOFF.baseMs);
  }

  if (error instanceof RPCError && !(error instanceof errors.TimedOutError) && error.code < 500) return undefined;

  return backoffDelay(attempt, SAVED_AUTH_BACKOFF);
}

function isRevokedSessionError(error: unknown) {
  return error instanceof RPCError && REVOKED_SESSION_ERRORS.has(error.errorMessage);
}

function getApiIdRejection(activeClient: TelegramClient) {
  return apiIdRejection && apiIdRejection.client === activeClient ? apiIdRejection.error : undefined;
}

function reportApiIdRejection(activeClient: TelegramClient, err: unknown) {
  if (!isApiIdRejectedError(err)) return false;
  if (activeClient !== client || getApiIdRejection(activeClient)) return true;

  apiIdRejection = { client: activeClient, error: err };
  invalidateResearchAccount();
  stopUpdatesManager();
  activeClient.destroy({ shouldKeepSession: true });
  sendApiUpdate({
    '@type': 'updateConnectionState',
    connectionState: 'connectionStateApiIdRejected',
  });
  return true;
}

export function setIsPremium({ isPremium }: { isPremium: boolean }) {
  client.setIsPremium(isPremium);
}

const LOG_OUT_TIMEOUT = 2500;
export async function destroy(noLogOut = false, noClearLocalDb = false) {
  const activeClient = client;
  invalidateResearchAccount();
  researchAccountRef = crypto.randomUUID();
  if (!noLogOut && activeClient.isConnected()) {
    await Promise.race([
      invokeRequest(new GramJs.auth.LogOut()),
      pause(LOG_OUT_TIMEOUT),
    ]);
  }

  if (activeClient !== client) return;
  if (!noClearLocalDb) {
    clearLocalDb();
    resetUpdatesManager();
  }

  stopUpdatesManager();
  activeClient.destroy();
}

export function disconnect() {
  invalidateResearchAccount();
  client.disconnect();
}

function invalidateResearchAccount() {
  RESEARCH_ABORT_CONTROLLERS.forEach((controller) => controller.abort(new Error('STALE_ACCOUNT')));
  RESEARCH_ABORT_CONTROLLERS.clear();
  // accountRef здесь не трогаем: смена сессии клиента меняет только epoch
  researchAccountEpoch = crypto.randomUUID();
}

export function getResearchAccountBinding() {
  const state = !client || !currentUserId ? 'initializing' : client.isConnected() ? 'ready' : 'unavailable';
  return { state, accountRef: researchAccountRef, accountEpoch: researchAccountEpoch };
}

export function getConnectedAccountEpoch(accountId: string) {
  return currentUserId === accountId && client?.isConnected() ? researchAccountEpoch : undefined;
}

export function createResearchController(jobId: string) {
  if (RESEARCH_ABORT_CONTROLLERS.has(jobId)) throw new Error('BUSY');
  const controller = new AbortController();
  RESEARCH_ABORT_CONTROLLERS.set(jobId, controller);
  return controller;
}

export function finishResearchController(jobId: string) {
  RESEARCH_ABORT_CONTROLLERS.delete(jobId);
}

export async function invokeResearchRequest<T extends GramJs.AnyRequest>(
  request: T, signal: AbortSignal, shouldNotResend?: boolean,
) {
  if (signal.aborted) throw signal.reason;
  const activeClient = client;
  const error = getApiIdRejection(activeClient);
  if (error) throw error;
  let result: T['__response'];
  try {
    result = await activeClient.invoke(request, undefined, signal, false, true, shouldNotResend);
  } catch (err) {
    reportApiIdRejection(activeClient, err);
    throw err;
  }
  if (signal.aborted) throw signal.reason;
  processAndUpdateEntities(result);
  return result;
}

export function getClient() {
  return client;
}

function onSessionUpdate(sessionData?: ApiSessionData) {
  sendApiUpdate({
    '@type': 'updateSession',
    sessionData,
  });
}

type UpdateConfig = GramJs.UpdateConfig & { _entities?: (GramJs.TypeUser | GramJs.TypeChat)[] };

export function handleGramJsUpdate(update: any) {
  processUpdate(update);

  if (update instanceof GramJs.UpdatesTooLong) {
    void handleTerminatedSession();
  } else {
    const updates = 'updates' in update ? update.updates : [update];
    updates.forEach((nestedUpdate: any) => {
      if (!(nestedUpdate instanceof GramJs.UpdateConfig)) return;

      const currentUser = (nestedUpdate as UpdateConfig)._entities
        ?.find((entity) => entity instanceof GramJs.User && buildApiPeerId(entity.id, 'user') === currentUserId);
      if (!(currentUser instanceof GramJs.User)) return;

      setIsPremium({ isPremium: Boolean(currentUser.premium) });
    });
  }
}

type InvokeRequestParams = {
  shouldThrow?: boolean;
  shouldIgnoreUpdates?: boolean;
  dcId?: number;
  shouldIgnoreErrors?: boolean;
  abortControllerChatId?: string;
  abortControllerThreadId?: ThreadId;
  abortControllerGroup?: 'call' | `draft-audio-transcription:${string}`;
  shouldRetryOnTimeout?: boolean;
};

export async function invokeRequest<T extends GramJs.AnyRequest>(
  request: T,
  params?: InvokeRequestParams & { shouldReturnTrue?: false },
): Promise<T['__response'] | undefined>;

export async function invokeRequest<T extends GramJs.AnyRequest>(
  request: T,
  params?: InvokeRequestParams & { shouldReturnTrue: true },
): Promise<true | undefined>;

export async function invokeRequest<T extends GramJs.AnyRequest>(
  request: T,
  params: InvokeRequestParams & { shouldReturnTrue?: boolean } = {},
) {
  const {
    shouldThrow, shouldIgnoreUpdates, dcId, shouldIgnoreErrors, abortControllerChatId, abortControllerThreadId,
    shouldRetryOnTimeout, abortControllerGroup,
  } = params;
  const shouldReturnTrue = Boolean(params.shouldReturnTrue);
  const activeClient = client;
  const error = getApiIdRejection(activeClient);
  if (error) {
    if (shouldThrow && !shouldIgnoreErrors) throw error;
    return undefined;
  }

  let abortSignal: AbortSignal | undefined;
  if (abortControllerChatId) {
    let controller = CHAT_ABORT_CONTROLLERS.get(abortControllerChatId);
    if (!controller) {
      controller = new ChatAbortController();
      CHAT_ABORT_CONTROLLERS.set(abortControllerChatId, controller);
    }

    abortSignal = abortControllerThreadId ? controller.getThreadSignal(abortControllerThreadId) : controller.signal;
  }

  if (abortControllerGroup) {
    let controller = ABORT_CONTROLLERS.get(abortControllerGroup);
    if (!controller) {
      controller = new AbortController();
      ABORT_CONTROLLERS.set(abortControllerGroup, controller);
    }
    abortSignal = controller.signal;
  }

  try {
    if (DEBUG) {
      log('INVOKE', request.className);
    }

    const result = await activeClient.invoke(request, dcId, abortSignal, shouldRetryOnTimeout);
    if (client !== activeClient || getApiIdRejection(activeClient)) return undefined;

    processAndUpdateEntities(result);

    if (DEBUG) {
      log('RESPONSE', request.className, result);
    }

    if (!shouldIgnoreUpdates && isResponseUpdate(result)) {
      processUpdate(result);
    }

    return shouldReturnTrue ? result && true : result;
  } catch (err: any) {
    if (reportApiIdRejection(activeClient, err) || activeClient !== client || getApiIdRejection(activeClient)) {
      if (shouldThrow && !shouldIgnoreErrors) throw err;
      return undefined;
    }
    if (shouldIgnoreErrors) return undefined;
    if (DEBUG) {
      log('INVOKE ERROR', request.className);
      // eslint-disable-next-line no-console
      console.debug('invokeRequest failed with payload', request);
      // eslint-disable-next-line no-console
      console.error(err);
    }

    const message = err instanceof RPCError ? err.errorMessage : err.message;

    if (message.includes('FROZEN_METHOD_INVALID')) {
      dispatchNotSupportedInFrozenAccountUpdate(err, request);
    }

    if (shouldThrow) {
      throw err;
    }

    dispatchErrorUpdate(err, request);

    return undefined;
  }
}

export function invokeRequestBeacon<T extends GramJs.AnyRequest>(
  request: T,
  dcId?: number,
) {
  if (DEBUG) {
    log('BEACON', request.className);
  }

  client.invokeBeacon(request, dcId);
}

export async function downloadMedia(
  args: {
    url: string; mediaFormat: ApiMediaFormat; start?: number; end?: number;
    isHtmlAllowed?: boolean; isPriority?: boolean; isResumable?: boolean;
  },
  onProgress?: ApiOnProgress,
) {
  const downloadClient = client;
  const resumeAccountId = args.isResumable && args.mediaFormat === ApiMediaFormat.BlobUrl ? currentUserId : undefined;
  const options = { ...args, resumeAccountId };
  const checkOwner = () => {
    if (downloadClient !== client || (resumeAccountId && resumeAccountId !== currentUserId)) {
      throw new Error('MEDIA_ACCOUNT_CHANGED');
    }
  };
  try {
    const result = await downloadMediaWithClient(options, downloadClient, onProgress);
    if (resumeAccountId) checkOwner();
    return result;
  } catch (err: unknown) {
    if (err instanceof RPCError) {
      if (err.errorMessage.startsWith('FILE_REFERENCE')) {
        if (DEBUG) {
          // eslint-disable-next-line no-console
          console.warn('Trying to repair file reference', args.url);
        }
        const isFileReferenceRepaired = await repairFileReference({ url: args.url });
        if (isFileReferenceRepaired) {
          checkOwner();
          const result = await downloadMediaWithClient(options, downloadClient, onProgress);
          if (resumeAccountId) checkOwner();
          return result;
        }

        if (DEBUG) {
          // eslint-disable-next-line no-console
          console.error('Failed to repair file reference', args.url);
        }
      }

      if (err.errorMessage === 'FILE_ID_INVALID' && args.url.includes('avatar')) {
        if (DEBUG) {
          // eslint-disable-next-line no-console
          console.warn('Inaccessible avatar image', args.url);
        }
        return undefined;
      }
    }

    if (DEBUG) {
      // eslint-disable-next-line no-console
      console.error('Failed to download media', args.url, err);
    }

    throw err;
  }
}

export async function downloadResearchSticker(document: GramJs.Document, checkJob: () => void) {
  checkJob();
  const activeClient = client;
  const progressCallback = Object.defineProperty(() => {}, 'isCanceled', {
    get() {
      try {
        checkJob();
        return activeClient !== client;
      } catch {
        return true;
      }
    },
  });
  const bytes = await activeClient.downloadFile(new GramJs.InputDocumentFileLocation({
    id: document.id,
    accessHash: document.accessHash,
    fileReference: document.fileReference,
    thumbSize: '',
  }), {
    dcId: document.dcId,
    fileSize: Number(document.size),
    workers: 1,
    isResearchRequest: true,
    progressCallback,
  });
  checkJob();
  if (activeClient !== client) throw new Error('STALE_ACCOUNT');
  return bytes instanceof Uint8Array ? bytes : undefined;
}
export function uploadFile(file: File, onProgress?: ApiOnProgress, resumeKey?: string) {
  return client.uploadFile({
    file, onProgress, workers: UPLOAD_WORKERS, resumeKey,
  });
}

export function updateTwoFaSettings(params: TwoFaParams) {
  return client.updateTwoFaSettings(params);
}

export function getTmpPassword(currentPassword: string, ttl?: number) {
  return client.getTmpPassword(currentPassword, ttl);
}

export function getCurrentPassword(currentPassword?: string) {
  return client.getCurrentPassword(currentPassword);
}

export function abortChatRequests(params: { chatId: string; threadId?: ThreadId }) {
  const { chatId, threadId } = params;
  const controller = CHAT_ABORT_CONTROLLERS.get(chatId);
  if (!threadId) {
    controller?.abort('Chat change');
    CHAT_ABORT_CONTROLLERS.delete(chatId);
    return;
  }

  controller?.abortThread(threadId, 'Thread change');
}

export function abortRequestGroup(group: string) {
  ABORT_CONTROLLERS.get(group)?.abort();
  ABORT_CONTROLLERS.delete(group);
}

export async function fetchCurrentUser() {
  const activeClient = client;
  const activeEpoch = researchAccountEpoch;
  const userFull = await invokeRequest(new GramJs.users.GetFullUser({
    id: new GramJs.InputUserSelf(),
  }));

  if (client !== activeClient || researchAccountEpoch !== activeEpoch
    || !userFull || !(userFull.users[0] instanceof GramJs.User)) {
    return;
  }

  const user = userFull.users[0];

  addUserToLocalDb(user);
  const currentUserFullInfo = buildApiUserFullInfo(userFull);
  const currentUser = buildApiUser(user)!;
  const accountRef = await deriveResearchAccountRef(currentUser.id);
  if (client !== activeClient || researchAccountEpoch !== activeEpoch) return;

  setMessageBuilderCurrentUserId(currentUser.id);
  onCurrentUserUpdate(currentUser, currentUserFullInfo);

  if (currentUserId && currentUserId !== currentUser.id) invalidateResearchAccount();
  researchAccountRef = accountRef;
  currentUserId = currentUser.id;
  setIsPremium({ isPremium: Boolean(currentUser.isPremium) });
}

export function dispatchErrorUpdate<T extends GramJs.AnyRequest>(err: Error, request: T) {
  const { message, code } = buildApiError(err);

  const isSlowMode = err instanceof errors.FloodError && (
    request instanceof GramJs.messages.SendMessage
    || request instanceof GramJs.messages.SendMedia
    || request instanceof GramJs.messages.SendMultiMedia
  );

  sendApiUpdate({
    '@type': 'error',
    error: {
      message,
      code,
      isSlowMode,
      hasErrorKey: true,
    },
  });
}

function dispatchNotSupportedInFrozenAccountUpdate<T extends GramJs.AnyRequest>(err: Error, request: T) {
  if (!(err instanceof RPCError)) return;
  const message = err.errorMessage;

  if (
    request instanceof GramJs.messages.GetPinnedDialogs
    || request instanceof GramJs.phone.GetGroupParticipants
    || request instanceof GramJs.channels.GetParticipant
    || request instanceof GramJs.channels.GetParticipants
    || request instanceof GramJs.messages.GetForumTopics) {
    return;
  }

  sendApiUpdate({
    '@type': 'notSupportedInFrozenAccount',
    error: {
      message,
    },
  });
}

async function handleTerminatedSession() {
  try {
    await invokeRequest(new GramJs.users.GetFullUser({
      id: new GramJs.InputUserSelf(),
    }), {
      shouldThrow: true,
    });
  } catch (err: any) {
    if (isRevokedSessionError(err)) {
      sendApiUpdate({
        '@type': 'updateConnectionState',
        connectionState: 'connectionStateBroken',
      });
    }
  }
}

export async function repairFileReference({
  url,
}: {
  url: string;
}) {
  const parsed = parseMediaUrl(url);
  if (!parsed) return undefined;

  const {
    entityId, mediaMatchType,
  } = parsed;

  if (mediaMatchType === 'document' || mediaMatchType === 'photo' || mediaMatchType === 'webDocument') {
    const entity = mediaMatchType === 'document'
      ? localDb.documents[entityId] : mediaMatchType === 'webDocument'
        ? localDb.webDocuments[entityId] : localDb.photos[entityId];
    if (!entity) return false;
    const repairableEntity = entity as RepairInfo;
    if (!repairableEntity.localRepairInfo) return false;
    const { localRepairInfo } = repairableEntity;

    if (localRepairInfo.type === 'story') {
      const result = await repairStoryMedia(localRepairInfo.peerId, localRepairInfo.id);
      return result;
    }

    if (localRepairInfo.type === 'message') {
      const result = await repairMessageMedia(localRepairInfo.peerId, localRepairInfo.id);
      return result;
    }

    if (localRepairInfo.type === 'webPage') {
      const result = await repairWebPageMedia(localRepairInfo.url);
      return result;
    }

    if (localRepairInfo.type === 'savedMusic') {
      const result = await repairSavedMusicMedia(localRepairInfo.peerId, entityId);
      return result;
    }
  }

  return false;
}

async function repairSavedMusicMedia(peerId: string, documentId: string) {
  const id = buildInputUserFromLocalDb(peerId);
  const document = localDb.documents[documentId];
  if (!id || !document) return false;

  const result = await invokeRequest(new GramJs.users.GetSavedMusicByID({
    id,
    documents: [new GramJs.InputDocument({
      id: document.id,
      accessHash: document.accessHash,
      fileReference: document.fileReference,
    })],
  }), {
    shouldIgnoreErrors: true,
  });

  if (!(result instanceof GramJs.users.SavedMusic)) return false;

  result.documents.forEach((doc) => {
    addDocumentToLocalDb(addSavedMusicRepairInfo(doc, peerId));
  });

  return true;
}

async function repairMessageMedia(peerId: string, messageId: number) {
  const type = getEntityTypeById(peerId);
  const inputChannel = buildInputChannelFromLocalDb(peerId);
  let result;

  if (type === 'channel' && inputChannel) {
    result = await invokeRequest(new GramJs.channels.GetMessages({
      channel: inputChannel,
      id: [new GramJs.InputMessageID({ id: messageId })],
    }), {
      shouldIgnoreErrors: true,
    });
  } else {
    result = await invokeRequest(
      new GramJs.messages.GetMessages({
        id: [new GramJs.InputMessageID({ id: messageId })],
      }),
      {
        shouldIgnoreErrors: true,
      },
    );
  }

  if (!result || result instanceof GramJs.messages.MessagesNotModified) return false;

  if (inputChannel && 'pts' in result) {
    updateChannelState(peerId, result.pts);
  }

  const message = result.messages[0];
  if (message instanceof GramJs.MessageEmpty) return false;

  processMessageAndUpdateThreadInfo(message);

  const apiMessage = buildApiMessage(message);
  if (apiMessage) {
    sendApiUpdate({
      '@type': 'updateMessage',
      chatId: apiMessage.chatId,
      id: apiMessage.id,
      message: apiMessage,
    });
  }
  return true;
}

async function repairStoryMedia(peerId: string, storyId: number) {
  const peer = buildInputPeerFromLocalDb(peerId);
  if (!peer) return false;

  const result = await invokeRequest(new GramJs.stories.GetStoriesByID({
    peer,
    id: [storyId],
  }), {
    shouldIgnoreErrors: true,
  });
  if (!result) return false;

  result.stories.forEach((story) => {
    const apiStory = buildApiStory(peerId, story);
    if (!apiStory || 'isDeleted' in apiStory) return;

    addStoryToLocalDb(story, peerId);
    sendApiUpdate({
      '@type': 'updateStory',
      peerId,
      story: apiStory,
    });
  });
  return true;
}

export async function repairWebPageMedia(url: string) {
  const result = await invokeRequest(new GramJs.messages.GetWebPage({
    url,
    hash: DEFAULT_PRIMITIVES.INT,
  }), {
    shouldIgnoreErrors: true,
  });

  if (!result?.webpage) return false;
  const webPage = buildWebPage(result.webpage);
  if (!webPage) return false;

  addWebPageMediaToLocalDb(result.webpage);
  sendApiUpdate({
    '@type': 'updateWebPage',
    webPage,
  });

  return webPage.webpageType === 'full';
}

export function setForceHttpTransport(forceHttpTransport: boolean) {
  client.setForceHttpTransport(forceHttpTransport);
}

export function setAllowHttpTransport(allowHttpTransport: boolean) {
  client.setAllowHttpTransport(allowHttpTransport);
}

export function setShouldDebugExportedSenders(value: boolean) {
  client.setShouldDebugExportedSenders(value);
}

export function requestChannelDifference(channelId: string) {
  requestChannelDifferenceFromUpdates(channelId);
}

export function setOpenedChannelIds(channelIds: string[]) {
  setOpenedChannelIdsInUpdates(channelIds);
}
