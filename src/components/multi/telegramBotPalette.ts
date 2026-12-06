import type { LangFn } from '../../util/localization';
import type { PaletteEntry } from './commandPalette.index';

import { getBotManagementStrings } from '../main/bots/botManagementStrings';

export type TelegramBotPaletteAction = 'manage';
export const BOT_MANAGEMENT_EVENT = 'relay:open-bot-management';

export function buildTelegramBotPaletteEntries(lang: LangFn): PaletteEntry<{
  type: 'telegramBotAction';
  action: TelegramBotPaletteAction;
}>[] {
  return [{
    id: 'telegram-manage-bots',
    group: 'telegram',
    title: getBotManagementStrings(lang.code).title,
    keywords: ['BotFather', 'Bot API', 'создать бота', 'настроить бота', 'токен', 'create bot', 'bot settings'],
    isSearchOnly: true,
    payload: { type: 'telegramBotAction', action: 'manage' },
  }];
}

export function runTelegramBotPaletteAction(action: TelegramBotPaletteAction) {
  if (action === 'manage') window.dispatchEvent(new Event(BOT_MANAGEMENT_EVENT));
}
