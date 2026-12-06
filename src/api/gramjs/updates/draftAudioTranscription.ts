import { createCallbackManager } from '../../../util/callbacks';

export const draftAudioTranscriptionUpdates = createCallbackManager<(id: string, text: string) => void>();
export const messageAudioTranscriptionUpdates = createCallbackManager<(id: string, text: string) => void>();
