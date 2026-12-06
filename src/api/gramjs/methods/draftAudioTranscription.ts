import { RPCError } from '../../../lib/gramjs/errors';
import { Api as GramJs } from '../../../lib/gramjs/tl';

import type { ApiOnProgress } from '../../types';

import Deferred from '../../../util/Deferred';
import { draftAudioTranscriptionUpdates } from '../updates/draftAudioTranscription';
import {
  abortRequestGroup, getConnectedAccountEpoch, invokeRequest, uploadFile,
} from './client';

type TranscriptionFailureReason = 'premium' | 'rate-limit' | 'invalid-audio' | 'server' | 'transport' | 'timeout';
type TranscriptionResult = { text: string } | { error: 'empty' | 'unavailable' | 'unsupported' }
  | { error: 'failed'; reason: TranscriptionFailureReason };

const MAX_EARLY_UPDATES = 16;
const TRANSCRIPTION_TIMEOUT_MS = 60_000;
const INVALID_AUDIO_ERRORS = new Set([
  'AUDIO_FILE_INVALID', 'AUDIO_FORMAT_INVALID', 'AUDIO_FORMAT_UNSUPPORTED', 'AUDIO_INVALID',
  'FILE_FORMAT_INVALID', 'FILE_ID_INVALID', 'FILE_MIME_TYPE_INVALID', 'FILE_PART_INVALID',
  'FILE_PARTS_INVALID', 'FILE_TOO_BIG', 'FILE_TYPE_INVALID', 'MSG_VOICE_MISSING', 'MSG_VOICE_TOO_LONG',
]);
const active = new Map<string, AbortController>();

export async function transcribeDraftAudio(
  { accountId, file, requestId }: { accountId: string; file: File; requestId: string },
): Promise<TranscriptionResult | undefined> {
  if (active.has(requestId)) return undefined;
  if (!file.size || file.type !== 'audio/ogg') return { error: 'empty' };

  const accountEpoch = getConnectedAccountEpoch(accountId);
  if (!accountEpoch) return { error: 'unavailable' };
  if (!GramJs.messages.TranscribeAudioFile) return { error: 'unsupported' };

  const controller = new AbortController();
  active.set(requestId, controller);
  const group = `draft-audio-transcription:${requestId}` as const;
  const onUploadProgress: ApiOnProgress = () => undefined;
  const transcription = new Deferred<string>();
  const aborted = new Deferred<undefined>();
  const earlyUpdates = new Map<string, string>();
  let transcriptionId: string | undefined;
  let hasTimedOut = false;
  const onAbort = () => {
    onUploadProgress.isCanceled = true;
    abortRequestGroup(group);
    aborted.resolve(undefined);
  };
  controller.signal.addEventListener('abort', onAbort, { once: true });

  const stopListening = draftAudioTranscriptionUpdates.addCallback((id, text) => {
    if (id === transcriptionId) {
      transcription.resolve(text);
    } else if (transcriptionId === undefined && earlyUpdates.size < MAX_EARLY_UPDATES) {
      earlyUpdates.set(id, text);
    }
  });
  const timeout = setTimeout(() => {
    hasTimedOut = true;
    controller.abort();
  }, TRANSCRIPTION_TIMEOUT_MS);
  const checkIsCurrent = () => !controller.signal.aborted
    && accountEpoch === getConnectedAccountEpoch(accountId);
  const getStoppedResult = (): TranscriptionResult | undefined => (
    hasTimedOut ? { error: 'failed', reason: 'timeout' } : undefined
  );

  try {
    const uploaded = await Promise.race([uploadFile(file, onUploadProgress), aborted.promise]);
    if (!uploaded || !checkIsCurrent()) return getStoppedResult();

    const result = await Promise.race([
      invokeRequest(new GramJs.messages.TranscribeAudioFile({ file: uploaded }), {
        abortControllerGroup: group,
        shouldRetryOnTimeout: false,
        shouldThrow: true,
      }),
      aborted.promise,
    ]);
    if (!checkIsCurrent()) return getStoppedResult();
    if (!(result instanceof GramJs.messages.TranscribedAudio)) return { error: 'unavailable' };

    transcriptionId = result.transcriptionId.toString();
    const text = result.pending
      ? (earlyUpdates.get(transcriptionId) ?? await Promise.race([transcription.promise, aborted.promise]))
      : result.text;
    if (!checkIsCurrent()) return getStoppedResult();
    const normalized = text?.trim();
    return normalized ? { text: normalized } : { error: 'empty' };
  } catch (error) {
    if (!checkIsCurrent()) return getStoppedResult();
    return buildTranscriptionFailure(error);
  } finally {
    clearTimeout(timeout);
    stopListening();
    controller.signal.removeEventListener('abort', onAbort);
    abortRequestGroup(group);
    active.delete(requestId);
  }
}

export function cancelDraftAudioTranscription(requestId: string) {
  active.get(requestId)?.abort();
}

function buildTranscriptionFailure(error: unknown): TranscriptionResult {
  if (!(error instanceof RPCError)) return { error: 'failed', reason: 'transport' };
  const code = error.errorMessage;
  if (code === 'METHOD_INVALID' || code === 'CONSTRUCTOR_INVALID') return { error: 'unsupported' };
  if (code === 'PREMIUM_ACCOUNT_REQUIRED') return { error: 'failed', reason: 'premium' };
  if (/^FLOOD_(?:PREMIUM_)?WAIT(?:_\d+)?$/.test(code)) return { error: 'failed', reason: 'rate-limit' };
  if (INVALID_AUDIO_ERRORS.has(code) || /^FILE_PART_\d+_MISSING$/.test(code)) {
    return { error: 'failed', reason: 'invalid-audio' };
  }
  return { error: 'failed', reason: 'server' };
}
