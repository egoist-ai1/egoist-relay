import { getGlobal } from '../global';

import { callApi } from '../api/gramjs';
import sampleUrl from './telegramDraftCheckSample.ogg?url&no-inline';

export type TelegramDraftCheckReason = `TELEGRAM_DRAFT_${
  'CHECKING' | 'MATCH' | 'EMPTY' | 'MISMATCH' | 'UNSUPPORTED' | 'UNAVAILABLE' | 'FAILED' | 'INTERRUPTED'
}`;

const RECEIPT_KEY = 'relay-draft-check-launch';
const MAX_SAMPLE_SIZE_BYTES = 4096;
const SAMPLE_READ_TIMEOUT_MS = 5000;
const EXPECTED_PHRASES = new Set(['one two three', '1 2 3', '123']);
let check: { launch: string; reason: TelegramDraftCheckReason } | undefined;

export function checkTelegramDraft(launch: string, accountId: string): TelegramDraftCheckReason {
  if (window.tauri?.checkTelegramDraft !== launch || !isAccountReady(accountId)) return 'TELEGRAM_DRAFT_UNAVAILABLE';
  if (check?.launch === launch) return check.reason;

  // Отметка переживает reload, чтобы один запуск приложения не отправил образец дважды.
  try {
    if (sessionStorage.getItem(RECEIPT_KEY) === launch) return 'TELEGRAM_DRAFT_INTERRUPTED';
    sessionStorage.setItem(RECEIPT_KEY, launch);
  } catch {
    return 'TELEGRAM_DRAFT_UNAVAILABLE';
  }

  const runningCheck = { launch, reason: 'TELEGRAM_DRAFT_CHECKING' as TelegramDraftCheckReason };
  check = runningCheck;
  void runCheck(accountId).then((reason) => {
    runningCheck.reason = reason;
  }, () => {
    runningCheck.reason = 'TELEGRAM_DRAFT_FAILED';
  });
  return runningCheck.reason;
}

async function runCheck(accountId: string): Promise<TelegramDraftCheckReason> {
  // Системный офлайн-синтез en-US произнёс «One two three». Микрофон не использовался.
  const response = await fetch(sampleUrl, { signal: AbortSignal.timeout(SAMPLE_READ_TIMEOUT_MS) });
  if (!response.ok) return 'TELEGRAM_DRAFT_FAILED';
  const sample = await response.blob();
  if (!sample.size || sample.size > MAX_SAMPLE_SIZE_BYTES) return 'TELEGRAM_DRAFT_FAILED';
  if (!isAccountReady(accountId)) return 'TELEGRAM_DRAFT_INTERRUPTED';

  const file = new File([sample], 'synthetic-voice.ogg', { type: 'audio/ogg' });
  const result = await callApi('transcribeDraftAudio', { file, accountId, requestId: crypto.randomUUID() });
  if (!result || !isAccountReady(accountId)) return 'TELEGRAM_DRAFT_INTERRUPTED';
  if ('error' in result) {
    switch (result.error) {
      case 'empty': return 'TELEGRAM_DRAFT_EMPTY';
      case 'unsupported': return 'TELEGRAM_DRAFT_UNSUPPORTED';
      case 'unavailable': return 'TELEGRAM_DRAFT_UNAVAILABLE';
      default: return 'TELEGRAM_DRAFT_FAILED';
    }
  }

  const text = result.text.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, ' ').trim();
  if (!text) return 'TELEGRAM_DRAFT_EMPTY';
  return EXPECTED_PHRASES.has(text) ? 'TELEGRAM_DRAFT_MATCH' : 'TELEGRAM_DRAFT_MISMATCH';
}

function isAccountReady(accountId: string) {
  const global = getGlobal();
  return global.currentUserId === accountId
    && global.connectionState === 'connectionStateReady'
    && global.auth.state === 'authorizationStateReady' && !global.passcode.isScreenLocked;
}
