import {
  memo, useEffect, useLayoutEffect, useRef, useState,
} from '../../../lib/teact/teact';
import { getActions, setGlobal } from '../../../global';

import type { IAnchorPosition } from '../../../types';
import type { ChannelFeedPost } from './channelFeed';
import type { ChannelFeedRatingActions } from './useChannelFeedRatings';

import { requestMeasure, requestMutation } from '../../../lib/fasterdom/fasterdom';
import { getMainUsername } from '../../../global/helpers';
import { addChats, addMessages } from '../../../global/reducers';
import {
  selectCanCopyMessageLink, selectChat, selectIsCurrentUserFrozen,
} from '../../../global/selectors';
import buildClassName from '../../../util/buildClassName';
import { formatIntegerCompact } from '../../../util/textFormat';
import { callApi } from '../../../api/gramjs/worker/connector';
import {
  canForwardChannelFeedMessage, canForwardChannelFeedPost, getChannelFeedPostActionContext,
} from './channelFeedPostActionContext';
import { getChannelNewsToolStrings } from './channelNewsToolStrings';

import useLang from '../../../hooks/useLang';
import useLastCallback from '../../../hooks/useLastCallback';
import useOldLang from '../../../hooks/useOldLang';
import useUniqueId from '../../../hooks/useUniqueId';

import Icon from '../../common/icons/Icon';
import Menu from '../../ui/Menu';
import MenuItem from '../../ui/MenuItem';

import styles from './ChannelFeedPostActions.module.scss';

type OwnProps = {
  accountId: string;
  isActive: boolean;
  post: ChannelFeedPost;
  rating?: ChannelFeedRatingActions;
  showViews?: boolean;
};

const ALBUM_LIMIT = 10;
const INTERACTIVE_CONTENT = 'a, button, input, select, textarea, audio, video, [contenteditable], [role="button"]';

function ChannelFeedPostActions({
  accountId, isActive, post, rating, showViews = true,
}: OwnProps) {
  const actions = getActions();
  const lang = useLang();
  const oldLang = useOldLang();
  const strings = getChannelNewsToolStrings(lang.code);
  const [anchor, setAnchor] = useState<IAnchorPosition>();
  const [isWaiting, setIsWaiting] = useState(false);

  const rootRef = useRef<HTMLDivElement>();
  const triggerRef = useRef<HTMLButtonElement>();
  const menuRef = useRef<HTMLDivElement>();
  const waitingRef = useRef(false);
  const menuId = useUniqueId();
  const context = isActive ? getChannelFeedPostActionContext(accountId, post) : undefined;
  const { message } = post;
  const canForward = context && canForwardChannelFeedPost(context, post);
  const canCopyLink = context && Boolean(getMainUsername(context.chat)) && !context.chat.isMonoforum;
  const canRate = Boolean(context && rating);
  const hasMenuItems = canForward || canCopyLink || canRate;
  const isMenuOpen = Boolean(anchor && hasMenuItems);

  useEffect(() => {
    if (isActive) return;
    setAnchor(undefined);
  }, [isActive]);

  useEffect(() => {
    if (!isMenuOpen) return;
    requestMutation(() => menuRef.current?.querySelector<HTMLElement>('[role="menuitem"]')?.focus());
  }, [isMenuOpen]);

  const getTriggerElement = useLastCallback(() => triggerRef.current);
  const getRootElement = useLastCallback(() => document.body);
  const getMenuElement = useLastCallback(() => menuRef.current);
  const getMenuLayout = useLastCallback(() => ({ withPortal: true }));
  const closeMenu = useLastCallback(() => {
    setAnchor(undefined);
    requestMutation(() => triggerRef.current?.focus({ preventScroll: true }));
  });

  const getActiveContext = useLastCallback(() => {
    if (!isActive || !rootRef.current?.isConnected || rootRef.current.closest('[hidden], [inert]')) return undefined;

    return getChannelFeedPostActionContext(accountId, post);
  });

  const handleMenu = useLastCallback(() => {
    if (anchor) {
      closeMenu();
      return;
    }
    requestMeasure(() => {
      const rect = triggerRef.current?.getBoundingClientRect();
      if (!rect || !getActiveContext()) return;
      setAnchor({
        x: rect.left, y: rect.bottom, width: rect.width, height: rect.height,
      });
    });
  });

  const canUsePostMenu = useLastCallback((target: EventTarget | null) => {
    if (!hasMenuItems || !getActiveContext() || !(target instanceof Element)) return false;

    const control = target.closest(INTERACTIVE_CONTENT);
    return !control || control.hasAttribute('data-feed-post');
  });

  const handleArticleContextMenu = useLastCallback((event: MouseEvent) => {
    if (event.defaultPrevented || !canUsePostMenu(event.target)) return;
    event.preventDefault();
    setAnchor({ x: event.clientX, y: event.clientY });
  });

  const handleArticleShortcut = useLastCallback((event: KeyboardEvent) => {
    const isMenuShortcut = event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10');
    if (event.defaultPrevented || !isMenuShortcut || !canUsePostMenu(event.target)) return;
    event.preventDefault();
    handleMenu();
  });

  useLayoutEffect(() => {
    const article = rootRef.current?.closest('article');
    if (!isActive || !article) return undefined;

    article.addEventListener('contextmenu', handleArticleContextMenu);
    article.addEventListener('keydown', handleArticleShortcut);
    return () => {
      article.removeEventListener('contextmenu', handleArticleContextMenu);
      article.removeEventListener('keydown', handleArticleShortcut);
    };
  }, [handleArticleContextMenu, handleArticleShortcut, isActive]);

  const handleCopyLink = useLastCallback(() => {
    const current = getActiveContext();
    if (!current || !getMainUsername(current.chat)) return;
    const { chat } = current;
    let { global } = current;
    const hadPeer = selectChat(global, chat.id) === chat;
    if (!hadPeer) global = addChats(global, { [chat.id]: chat });
    if (!selectCanCopyMessageLink(global, message)) return;
    if (!hadPeer) setGlobal(global);
    actions.copyMessageLink({ chatId: chat.id, messageId: message.id, shouldIncludeGrouped: true });
  });

  const handleRate = useLastCallback((isInteresting: boolean) => {
    if (!rating || !getActiveContext()) return;
    if (isInteresting) rating.onRateInteresting(post);
    else rating.onHideUninteresting(post);
  });

  const handleForward = useLastCallback(async () => {
    const current = getActiveContext();
    if (!current || waitingRef.current || !canForwardChannelFeedPost(current, post)) return;
    if (selectIsCurrentUserFrozen(current.global)) {
      actions.openFrozenAccountModal();
      return;
    }

    const { chat: { id: chatId }, global: { currentUserId } } = current;
    // Telegram хранит альбом рядом с выбранным сообщением. Проверяем соседние ID на случай границы страницы ленты.
    const messageIds = message.groupedId
      ? Array.from({ length: ALBUM_LIMIT * 2 - 1 }, (_, index) => message.id - ALBUM_LIMIT + 1 + index)
        .filter((id) => id > 0)
      : [message.id];
    const showUnavailable = () => actions.showNotification({ message: oldLang('ErrorOccurred') });
    waitingRef.current = true;
    setIsWaiting(true);
    try {
      const fetched = await callApi('fetchMessagesById', { chat: current.chat, messageIds });
      const next = getActiveContext();
      if (!next || next.global.currentUserId !== currentUserId) return;
      if (!fetched || !canForwardChannelFeedPost(next, post) || selectIsCurrentUserFrozen(next.global)) {
        showUnavailable();
        return;
      }

      const messages = fetched.filter((item) => (
        item.chatId === chatId && (message.groupedId ? item.groupedId === message.groupedId : item.id === message.id)
      ));
      if (!messages.some(({ id }) => id === message.id) || messages.some((item) => (
        !canForwardChannelFeedMessage(next.global, item)
      ))) {
        showUnavailable();
        return;
      }

      let global = next.global;
      if (selectChat(global, chatId) !== next.chat) global = addChats(global, { [chatId]: next.chat });
      // Только явно открытая публикация попадает в штатный кэш для работы выбора получателей.
      global = addMessages(global, messages);
      setGlobal(global);
      const forwardIds = messages.map(({ id }) => id);
      actions.openForwardMenu({ fromChatId: chatId, messageIds: forwardIds });
    } catch {
      if (getActiveContext()) showUnavailable();
    } finally {
      waitingRef.current = false;
      if (rootRef.current?.isConnected) setIsWaiting(false);
    }
  });

  const viewsCount = message.viewsCount;
  const viewsLabel = viewsCount === undefined ? undefined
    : lang('ChannelStatsViewsCount', { count: lang.number(viewsCount) }, { pluralValue: viewsCount });

  return (
    <div className={styles.actions} ref={rootRef}>
      {showViews && viewsCount !== undefined && (
        <span className={styles.views} role="img" title={viewsLabel} aria-label={viewsLabel}>
          <Icon name="channelviews" />
          {formatIntegerCompact(lang, viewsCount)}
        </span>
      )}
      {hasMenuItems && (
        <div className={styles.menuTrigger}>
          <button
            ref={triggerRef}
            type="button"
            className={buildClassName('Button smaller round translucent', styles.press)}
            aria-label={lang('AccDescrMoreOptions')}
            aria-haspopup="menu"
            aria-controls={menuId}
            aria-expanded={isMenuOpen}
            onClick={handleMenu}
          >
            <Icon name="more" />
          </button>
          {anchor && (
            <Menu
              ref={menuRef}
              id={menuId}
              ariaLabel={lang('AccDescrMoreOptions')}
              isOpen={isMenuOpen}
              positionX="right"
              anchor={anchor}
              getTriggerElement={getTriggerElement}
              getRootElement={getRootElement}
              getMenuElement={getMenuElement}
              getLayout={getMenuLayout}
              autoClose
              withPortal
              onClose={closeMenu}
            >
              {canRate && (
                <>
                  <MenuItem icon="heart-outline" onClick={() => handleRate(true)}>{strings.interesting}</MenuItem>
                  <MenuItem icon="eye-crossed-outline" onClick={() => handleRate(false)}>
                    {strings.notInterested}
                  </MenuItem>
                </>
              )}
              {canCopyLink && <MenuItem icon="link" onClick={handleCopyLink}>{lang('CopyLink')}</MenuItem>}
              {canForward && (
                <MenuItem icon="forward" disabled={isWaiting} onClick={() => void handleForward()}>
                  {lang('Forward')}
                </MenuItem>
              )}
            </Menu>
          )}
        </div>
      )}
    </div>
  );
}

export default memo(ChannelFeedPostActions);
