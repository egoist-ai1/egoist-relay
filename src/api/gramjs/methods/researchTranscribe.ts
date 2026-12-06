import { RPCError } from '../../../lib/gramjs/errors';
import { Api as GramJs } from '../../../lib/gramjs/tl';

import Deferred from '../../../util/Deferred';
import { messageAudioTranscriptionUpdates } from '../updates/draftAudioTranscription';

type SendRequest = <T extends GramJs.AnyRequest>(request: T, shouldCommit?: boolean) => Promise<T['__response']>;

const MAX_EARLY_UPDATES = 16;
const TRANSCRIPTION_TIMEOUT_MS = 60_000;
const INVALID_AUDIO_CODES = new Set([
  'AUDIO_FILE_INVALID',
  'AUDIO_FORMAT_INVALID',
  'AUDIO_FORMAT_UNSUPPORTED',
  'AUDIO_INVALID',
  'MSG_ID_INVALID',
  'MSG_VOICE_MISSING',
  'TRANSCRIPTION_FAILED',
]);

function mapTranscribeError(error: unknown): never {
  const code = error instanceof RPCError
    ? error.errorMessage
    : (error instanceof Error ? error.message : '');
  if (code === 'PREMIUM_ACCOUNT_REQUIRED') {
    throw new Error('PREMIUM_REQUIRED');
  }
  if (INVALID_AUDIO_CODES.has(code)) {
    throw new Error('INVALID_INPUT');
  }
  throw error instanceof Error ? error : new Error('PLATFORM_ERROR');
}

export async function runTranscribeAudio({
  peer,
  peerId,
  msgId,
  sourceUrl,
  sendRequest,
  signal,
  checkJob,
}: {
  peer: GramJs.TypeInputPeer;
  peerId: string;
  msgId: number;
  sourceUrl?: string;
  sendRequest: SendRequest;
  signal: AbortSignal;
  checkJob: () => void;
}) {
  checkJob();
  const deferred = new Deferred<string>();
  const aborted = new Deferred<never>();
  aborted.promise.catch(() => undefined);
  const earlyUpdates = new Map<string, string>();
  let transcriptionId: string | undefined;

  const onAbort = () => aborted.reject(new Error('CANCELLED'));
  signal.addEventListener('abort', onAbort, { once: true });

  const stopListening = messageAudioTranscriptionUpdates.addCallback((id, text) => {
    if (id === transcriptionId) {
      deferred.resolve(text);
    } else if (transcriptionId === undefined && earlyUpdates.size < MAX_EARLY_UPDATES) {
      earlyUpdates.set(id, text);
    }
  });

  let timeout: ReturnType<typeof setTimeout> | undefined;
  const timeoutPromise = new Promise<never>((_, reject) => {
    timeout = setTimeout(() => reject(new Error('DEADLINE_EXCEEDED')), TRANSCRIPTION_TIMEOUT_MS);
  });
  timeoutPromise.catch(() => undefined);

  try {
    const result = await sendRequest(new GramJs.messages.TranscribeAudio({
      peer,
      msgId,
    })).catch(mapTranscribeError);
    checkJob();

    if (!(result instanceof GramJs.messages.TranscribedAudio)) {
      throw new Error('ADAPTER_FAILED');
    }

    transcriptionId = result.transcriptionId.toString();
    const text = result.pending
      ? (earlyUpdates.get(transcriptionId)
        ?? await Promise.race([deferred.promise, timeoutPromise, aborted.promise]))
      : result.text;
    checkJob();

    return {
      schemaVersion: 1,
      type: 'telegram.transcription',
      id: `${peerId}:${msgId}`,
      peerId,
      messageId: msgId,
      ...(sourceUrl ? { sourceUrl } : {}),
      transcriptionId,
      text: text ?? '',
      ...(typeof result.trialRemainsNum === 'number' ? { trialRemainsNum: result.trialRemainsNum } : {}),
    };
  } finally {
    if (timeout) clearTimeout(timeout);
    stopListening();
    signal.removeEventListener('abort', onAbort);
  }
}
