import type { ApiChat, ApiMessage } from '../../api/types';
import type { GlobalState } from '../types';

import { MAX_INT_32 } from '../../config';
import { getServerTime } from '../../util/serverTime';
import { isChatSuperGroup } from './chats';
import { hasMessageTtl } from './messages';

export const AUDIO_TRANSCRIPTION_TIMEOUT = 60_000;

export function getTranscribableMedia(message: ApiMessage) {
  if (message.isEphemeral || message.isScheduled || hasMessageTtl(message)
    || !Number.isInteger(message.id) || message.id <= 0 || message.id > MAX_INT_32) {
    return undefined;
  }

  return message.content.voice || (message.content.video?.isRound ? message.content.video : undefined);
}

export function canUseAudioTranscriptionTrial(global: GlobalState, chat: ApiChat, duration: number) {
  const {
    groupTranscribeLevelMin, transcribeAudioTrialWeeklyNumber, transcribeAudioTrialDurationMax,
  } = global.appConfig;
  if (isChatSuperGroup(chat) && groupTranscribeLevelMin > 0 && (chat.boostLevel ?? 0) >= groupTranscribeLevelMin) {
    return true;
  }

  const trial = global.audioTranscriptionTrial;
  if (trial && trial.userId === global.currentUserId && trial.remaining <= 0 && trial.resetAt > getServerTime()) {
    return false;
  }

  return transcribeAudioTrialWeeklyNumber !== 0
    && (transcribeAudioTrialDurationMax === undefined || duration <= transcribeAudioTrialDurationMax);
}
