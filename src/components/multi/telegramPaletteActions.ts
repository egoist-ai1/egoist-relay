import { getActions, getGlobal } from '../../global';

import type { GlobalState } from '../../global/types';
import type { LangFn } from '../../util/localization';
import type { PaletteEntry } from './commandPalette.index';
import { LeftColumnContent, SettingsScreens } from '../../types';

import { isChatChannel, isChatGroup } from '../../global/helpers';
import {
  selectCanManage, selectCurrentChat, selectCurrentMessageList, selectIsCurrentUserFrozen,
} from '../../global/selectors';

export type TelegramPaletteAction =
  | { kind: 'newGroup' | 'newChannel' | 'editProfile' | 'installedStickers' | 'createSticker' }
  | { kind: 'manageGroup' | 'manageChannel'; chatId: string };

type Payload = { type: 'telegramAction'; action: TelegramPaletteAction };

export const STICKER_STUDIO_EVENT = 'relay:open-sticker-studio';

export const TELEGRAM_PALETTE_ACTION_ICONS: Record<TelegramPaletteAction['kind'], string> = {
  newGroup: 'group',
  newChannel: 'channel',
  editProfile: 'edit',
  installedStickers: 'smile',
  createSticker: 'smile',
  manageGroup: 'group',
  manageChannel: 'channel',
};

export function buildTelegramPaletteActions(
  lang: LangFn, global: GlobalState, canTargetChat: boolean,
): PaletteEntry<Payload>[] {
  const entries: PaletteEntry<Payload>[] = [
    buildEntry({ kind: 'newGroup' }, lang('NewGroup'), ['create group', 'создать группу']),
    buildEntry({ kind: 'newChannel' }, lang('NewChannel'), ['create channel', 'создать канал']),
    buildEntry({ kind: 'editProfile' }, lang('SettingsInformation'), [
      lang('AriaEditProfilePhoto'), 'profile avatar', 'профиль аватар фото',
    ]),
    buildEntry({ kind: 'installedStickers' }, lang('MenuStickers'), [
      'installed stickers reorder', 'установленные стикеры порядок',
    ]),
    buildEntry({ kind: 'createSticker' }, lang('RelayPaletteCreateSticker'), [
      'create stickers sticker packs', 'создать стикеры стикерпак наборы',
    ]),
  ];

  const chat = canTargetChat ? selectManageableChat(global) : undefined;
  if (chat) {
    const isChannel = isChatChannel(chat);
    entries.push(buildEntry(
      { kind: isChannel ? 'manageChannel' : 'manageGroup', chatId: chat.id },
      lang(isChannel ? 'RelayPaletteManageChannel' : 'RelayPaletteManageGroup'),
      ['admin rights members avatar appearance', 'редактировать права участники оформление аватар'],
      chat.title,
    ));
  }

  return entries;
}

export function runTelegramPaletteAction(action: TelegramPaletteAction, canTargetChat: boolean) {
  const global = getGlobal();
  const actions = getActions();

  switch (action.kind) {
    case 'manageGroup':
    case 'manageChannel': {
      const chat = canTargetChat ? selectManageableChat(global) : undefined;
      if (chat?.id !== action.chatId || isChatChannel(chat) !== (action.kind === 'manageChannel')) {
        actions.showNotification({ message: { key: 'RelayOperationUnavailable' } });
        return;
      }
      if (selectIsCurrentUserFrozen(global)) {
        actions.openFrozenAccountModal();
        return;
      }
      actions.toggleManagement({ force: true });
      break;
    }
    case 'newGroup':
    case 'newChannel':
      if (selectIsCurrentUserFrozen(global)) {
        actions.openFrozenAccountModal();
        return;
      }
      actions.openLeftColumnContent({
        contentKey: action.kind === 'newGroup' ? LeftColumnContent.NewGroupStep1 : LeftColumnContent.NewChannelStep1,
      });
      break;
    case 'editProfile':
      actions.openSettingsScreen({ screen: SettingsScreens.EditProfile });
      break;
    case 'installedStickers':
      actions.openSettingsScreen({ screen: SettingsScreens.Stickers });
      break;
    case 'createSticker':
      window.dispatchEvent(new Event(STICKER_STUDIO_EVENT));
      break;
  }
}

function buildEntry(
  action: TelegramPaletteAction, title: string, keywords: string[], subtitle?: string,
): PaletteEntry<Payload> {
  return {
    id: `telegram-action:${action.kind}`,
    group: 'actions',
    title,
    subtitle,
    keywords,
    isSearchOnly: true,
    payload: { type: 'telegramAction', action },
  };
}

function selectManageableChat(global: GlobalState) {
  const chat = selectCurrentChat(global);
  if (!chat || selectCurrentMessageList(global)?.type !== 'thread'
    || !(isChatGroup(chat) || isChatChannel(chat)) || !selectCanManage(global, chat.id)) return undefined;

  return chat;
}
