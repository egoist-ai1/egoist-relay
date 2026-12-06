import type { ApiChat } from '../../api/types';
import type { GlobalState } from '../types';

import { DEFAULT_APP_CONFIG } from '../../limits';
import { getHasAdminRight, isChatChannel, isChatSuperGroup } from './chats';

export function canEditChatProfileColor(chat: ApiChat) {
  return (isChatChannel(chat) || isChatSuperGroup(chat)) && !chat.isMonoforum && !chat.isNotJoined
    && chat.profileColor?.type !== 'collectible' && getHasAdminRight(chat, 'changeInfo');
}

export function getChatProfileColorMinLevel(
  global: Pick<GlobalState, 'appConfig' | 'peerColors'>, chat: ApiChat, colorId?: number,
) {
  const isChannel = isChatChannel(chat);
  const baseMinLevel = isChannel
    ? global.appConfig.channelProfileColorLevelMin ?? DEFAULT_APP_CONFIG.channelProfileColorLevelMin
    : global.appConfig.groupProfileColorLevelMin ?? DEFAULT_APP_CONFIG.groupProfileColorLevelMin;

  if (colorId === undefined) return baseMinLevel;

  const palette = global.peerColors?.profile?.[colorId];
  const paletteMinLevel = isChannel ? palette?.channelMinLevel : palette?.groupMinLevel;
  if (!palette || palette.isHidden || paletteMinLevel === undefined) return undefined;

  return Math.max(baseMinLevel, paletteMinLevel);
}
