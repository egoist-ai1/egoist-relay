import { memo, useRef, useState } from '../../../lib/teact/teact';
import { getActions, getGlobal, withGlobal } from '../../../global';

import type {
  ChannelNewsSubscriptionAction, ChannelNewsSubscriptionResult,
} from '../../../api/gramjs/methods/channelNewsTools';
import type { ApiChat } from '../../../api/types';

import { MUTE_INDEFINITE_TIMESTAMP, UNMUTE_TIMESTAMP } from '../../../config';
import { getMainUsername } from '../../../global/helpers';
import { selectChat, selectIsCurrentUserFrozen } from '../../../global/selectors';
import { extractCurrentThemeParams } from '../../../util/themeStyle';
import { callApi } from '../../../api/gramjs/worker/connector';
import { canReadChannelFeedChat } from './channelFeedPermissions';
import { getChannelNewsToolStrings } from './channelNewsToolStrings';

import useFlag from '../../../hooks/useFlag';
import useLang from '../../../hooks/useLang';
import useLastCallback from '../../../hooks/useLastCallback';

import Button from '../../ui/Button';
import ConfirmDialog from '../../ui/ConfirmDialog';
import DropdownMenu from '../../ui/DropdownMenu';
import MenuItem from '../../ui/MenuItem';

import footerStyles from '../../middle/footer/FooterActionBar.module.scss';
import styles from './ChannelNewsTools.module.scss';

type OwnProps = {
  accountId: string;
  chatId: string;
  isMuted?: boolean;
};

type StateProps = {
  chat?: ApiChat;
  isArchived?: boolean;
};

function ChannelNewsSubscription({
  accountId, chatId, chat, isMuted, isArchived,
}: OwnProps & StateProps) {
  const actions = getActions();
  const lang = useLang();
  const strings = getChannelNewsToolStrings(lang.code);
  const [isWaiting, setIsWaiting] = useState(false);
  const [isConfirmOpen, openConfirm, closeConfirm] = useFlag();
  const rootRef = useRef<HTMLDivElement>();
  const isWaitingRef = useRef(false);

  const getCurrentChat = useLastCallback(() => {
    const global = getGlobal();
    const current = selectChat(global, chatId);
    if (!rootRef.current?.isConnected || rootRef.current.closest('[hidden], [inert]')
      || global.currentUserId !== accountId || global.passcode?.isScreenLocked
      || global.connectionState !== 'connectionStateReady'
      || current?.type !== 'chatTypeChannel' || !current.accessHash || !canReadChannelFeedChat(current)) {
      return undefined;
    }
    if (selectIsCurrentUserFrozen(global)) {
      actions.openFrozenAccountModal();
      return undefined;
    }
    return current;
  });

  const run = useLastCallback(async (action: ChannelNewsSubscriptionAction) => {
    const current = getCurrentChat();
    if (!current || isWaitingRef.current) return;
    if (action === 'add' && (current.isInNews || !current.isNotJoined)) return;
    if (action === 'move' && (current.isInNews || current.isNotJoined || current.isOwner)) return;
    if (action === 'remove' && !current.isInNews) return;

    isWaitingRef.current = true;
    setIsWaiting(true);
    let result: ChannelNewsSubscriptionResult | undefined;
    try {
      const theme = action === 'add' ? extractCurrentThemeParams() : undefined;
      result = await callApi('updateChannelNewsSubscription', { chat: current, action, theme });
    } catch {
      // Ошибка отображается в той же панели
    } finally {
      isWaitingRef.current = false;
      if (rootRef.current?.isConnected) setIsWaiting(false);
    }
    const global = getGlobal();
    if (global.currentUserId !== accountId || global.passcode?.isScreenLocked
      || !rootRef.current?.isConnected || rootRef.current.closest('[hidden], [inert]')) return;
    if (typeof result === 'object') {
      const { botId, url, queryId, isFullscreen, isSameOrigin } = result;
      actions.openChatInviteWebView({
        botId, url, queryId, peerId: chatId, isFullscreen, isSameOrigin, isBroadcast: true,
      });
      return;
    }
    if (result === 'pending') {
      actions.showNotification({ message: lang('RequestToJoinChannelSentDescription') });
    } else if (!result) {
      actions.showNotification({ message: strings.channelUnavailable });
    }
  });

  const handleRemove = useLastCallback(() => {
    const current = getCurrentChat();
    if (!current?.isInNews) return;
    if (getMainUsername(current)) void run('remove');
    else openConfirm();
  });

  const handleConfirmRemove = useLastCallback(() => {
    closeConfirm();
    void run('remove');
  });

  const handleAddToChats = useLastCallback(() => {
    if (getCurrentChat()?.isInNews) actions.joinChannel({ chatId });
  });

  const handleToggleMute = useLastCallback(() => {
    const current = getCurrentChat();
    if (current && !current.isNotJoined) {
      actions.updateChatMutedState({ chatId, mutedUntil: isMuted ? UNMUTE_TIMESTAMP : MUTE_INDEFINITE_TIMESTAMP });
    }
  });

  const handleToggleArchive = useLastCallback(() => {
    const current = getCurrentChat();
    if (current && !current.isNotJoined) actions.toggleChatArchived({ id: chatId });
  });

  const renderTrigger = useLastCallback(({ onTrigger, isOpen }: { onTrigger: () => void; isOpen?: boolean }) => (
    <button
      className={`Button secondary smaller ${footerStyles.centerButton} ${styles.subscriptionTrigger}`}
      type="button"
      aria-haspopup="menu"
      aria-expanded={Boolean(isOpen)}
      disabled={isWaiting}
      onClick={onTrigger}
    >
      {chat?.isInNews ? strings.addedToNews : strings.addedToChats}
    </button>
  ));

  if (!chat || chat.isForbidden || chat.isRestricted) return undefined;
  const canAdd = !chat.isInNews && chat.isNotJoined;

  return (
    <div className={footerStyles.root} data-footer-action-bar ref={rootRef}>
      <div className={footerStyles.plate}>
        {canAdd ? (
          <Button
            className={footerStyles.centerButton}
            size="smaller"
            disabled={isWaiting}
            noForcedUpperCase
            onClick={() => void run('add')}
          >
            {strings.addToNews}
          </Button>
        ) : (
          <DropdownMenu
            className={styles.subscriptionMenu}
            trigger={renderTrigger}
            positionY="bottom"
            withPortal
          >
            {chat.isInNews ? (
              <>
                <MenuItem icon="add" onClick={handleAddToChats}>{strings.addToChats}</MenuItem>
                <MenuItem icon="delete" destructive onClick={handleRemove}>{strings.removeFromNews}</MenuItem>
              </>
            ) : (
              <>
                <MenuItem icon={isMuted ? 'unmute' : 'mute'} onClick={handleToggleMute}>
                  {lang(isMuted ? 'ChatsUnmute' : 'ChatsMute')}
                </MenuItem>
                <MenuItem icon={isArchived ? 'unarchive' : 'archive'} onClick={handleToggleArchive}>
                  {lang(isArchived ? 'Unarchive' : 'Archive')}
                </MenuItem>
                {!chat.isOwner && (
                  <MenuItem icon="delete" destructive onClick={() => void run('move')}>{strings.moveToNews}</MenuItem>
                )}
              </>
            )}
          </DropdownMenu>
        )}
      </div>
      {isConfirmOpen && (
        <ConfirmDialog
          isOpen
          title={strings.removeFromNews}
          text={strings.removeFromNewsPrompt}
          confirmLabel={strings.removeFromNews}
          confirmIsDestructive
          confirmHandler={handleConfirmRemove}
          onClose={closeConfirm}
        />
      )}
    </div>
  );
}

export default memo(withGlobal<OwnProps>((global, { chatId }): Complete<StateProps> => ({
  chat: selectChat(global, chatId),
  isArchived: global.chats.listIds.archived?.includes(chatId),
}))(ChannelNewsSubscription));
