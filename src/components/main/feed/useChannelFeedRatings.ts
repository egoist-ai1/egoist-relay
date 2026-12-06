import { useEffect, useRef, useState } from '../../../lib/teact/teact';
import { getActions } from '../../../global';

import type { ChannelFeedPost } from './channelFeed';

import { requestNextMutation } from '../../../lib/fasterdom/fasterdom';
import { selectIsCurrentUserFrozen } from '../../../global/selectors';
import { callApi } from '../../../api/gramjs';
import { getChannelFeedPostActionContext } from './channelFeedPostActionContext';

import useLang from '../../../hooks/useLang';
import useLastCallback from '../../../hooks/useLastCallback';

const CONFIRMATION_DURATION = 3000;

export type ChannelFeedRatingActions = {
  onRateInteresting: (post: ChannelFeedPost) => void;
  onHideUninteresting: (post: ChannelFeedPost) => void;
};

export type ChannelFeedHiddenPostState = {
  isSending: boolean;
  confirmation?: 'similar' | 'channel';
  onUndo: NoneToVoidFunction;
  onConfirm: (hideChannel: boolean) => void;
  onPassed: NoneToVoidFunction;
};

type Options = {
  post: ChannelFeedPost;
  active: boolean;
  accountId: string;
  enabled: boolean;
  onRemove: (postKey: string) => void;
};

type HeldRating = { post: ChannelFeedPost; accountId: string };

function getRatingContext({ post, accountId }: HeldRating) {
  const context = getChannelFeedPostActionContext(accountId, post);
  if (!context?.chat.accessHash || context.global.connectionState !== 'connectionStateReady'
    || document.getElementById('relay-telegram-pane')?.inert
    || selectIsCurrentUserFrozen(context.global)) return undefined;
  return context;
}

function getRatingMessageId(post: ChannelFeedPost) {
  return post.albumMessages?.[0]?.id ?? post.message.id;
}

function restorePostFocus(postKey: string) {
  requestNextMutation(() => {
    const rows = document.querySelectorAll<HTMLButtonElement>(
      '#telegram-feed [role="tabpanel"]:not([hidden]) [data-feed-post]',
    );
    Array.from(rows).find((row) => row.dataset.feedPost === postKey)?.focus({ preventScroll: true });
  });
}

export default function useChannelFeedRatings({
  post, active, accountId, enabled, onRemove,
}: Options): { rating?: ChannelFeedRatingActions; hidden?: ChannelFeedHiddenPostState } {
  const lang = useLang();
  const isRussian = /^ru(?:-|$)/i.test(lang.code);
  const [isHidden, setIsHidden] = useState(false);
  const [isSending, setIsSending] = useState(false);
  const [confirmation, setConfirmation] = useState<ChannelFeedHiddenPostState['confirmation']>();
  const heldRef = useRef<HeldRating>();
  const inFlightRef = useRef(false);
  const mountedRef = useRef(true);
  const removalTimerRef = useRef<number>();
  const getEntry = useLastCallback((target: ChannelFeedPost) => ({ accountId, post: target }));
  const isCurrent = useLastCallback((entry: HeldRating) => (
    mountedRef.current && accountId === entry.accountId && post.key === entry.post.key
  ));

  const notifyFailure = useLastCallback((entry: HeldRating) => {
    if (!isCurrent(entry) || !getRatingContext(entry)) return;
    getActions().showNotification({
      message: isRussian ? 'Не удалось сохранить оценку.' : 'Could not save your rating.',
    });
  });

  const handleLike = useLastCallback(async (target: ChannelFeedPost) => {
    if (!enabled || !active || inFlightRef.current || heldRef.current) return;
    const entry = getEntry(target);
    const context = getRatingContext(entry);
    if (!context) return;

    inFlightRef.current = true;
    try {
      const accepted = await callApi('rateNewsPost', {
        chat: context.chat, messageId: getRatingMessageId(target), isInteresting: true,
      });
      if (!accepted) throw new Error('News rating was refused');
      if (isCurrent(entry) && getRatingContext(entry)) {
        getActions().showNotification({
          message: isRussian ? 'Будет больше похожих публикаций.' : 'You’ll see more posts like this.',
        });
      }
    } catch {
      notifyFailure(entry);
    } finally {
      inFlightRef.current = false;
    }
  });

  const handleHide = useLastCallback((target: ChannelFeedPost) => {
    if (!enabled || !active || inFlightRef.current || heldRef.current || isHidden) return;
    const entry = getEntry(target);
    if (!getRatingContext(entry)) return;
    heldRef.current = entry;
    setIsHidden(true);
  });

  const handleUndo = useLastCallback(() => {
    if (!active || !heldRef.current) return;
    heldRef.current = undefined;
    setIsHidden(false);
    restorePostFocus(post.key);
  });

  const release = useLastCallback(async (answer?: 'similar' | 'channel', shouldUpdate = true) => {
    const entry = heldRef.current;
    if (!entry) return;
    heldRef.current = undefined;
    inFlightRef.current = true;
    if (shouldUpdate) setIsSending(true);
    let wasPostHidden = false;
    try {
      const context = getRatingContext(entry);
      if (!context) return;
      wasPostHidden = Boolean(await callApi('rateNewsPost', {
        chat: context.chat, messageId: getRatingMessageId(entry.post), isInteresting: false,
      }).catch(() => false));

      if (answer === 'channel') {
        const current = getRatingContext(entry);
        const didHideChannel = current && await callApi('hideNewsChannel', {
          chat: current.chat, recommendation: entry.post.recommendation,
        });
        if (!didHideChannel) throw new Error('News channel feedback was refused');
        wasPostHidden = true;
      }
      if (!wasPostHidden) throw new Error('News rating was refused');

      if (!shouldUpdate || !isCurrent(entry)) return;
      if (!answer) {
        onRemove(entry.post.key);
        return;
      }
      setConfirmation(answer);
      removalTimerRef.current = window.setTimeout(() => {
        if (isCurrent(entry)) onRemove(entry.post.key);
      }, CONFIRMATION_DURATION);
    } catch {
      if (shouldUpdate && isCurrent(entry)) {
        notifyFailure(entry);
        if (wasPostHidden) onRemove(entry.post.key);
      }
    } finally {
      inFlightRef.current = false;
      if (shouldUpdate && isCurrent(entry)) {
        setIsSending(false);
        if (!wasPostHidden) setIsHidden(false);
      }
    }
  });

  const handleConfirm = useLastCallback((hideChannel: boolean) => {
    if (active) void release(hideChannel ? 'channel' : 'similar');
  });

  const handlePassed = useLastCallback(() => {
    if (active) void release();
  });

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      window.clearTimeout(removalTimerRef.current);
      // Уход из списка подтверждает только уже выбранное «Неинтересно».
      void release(undefined, false);
    };
  }, [release]);

  return {
    rating: enabled && active && getRatingContext({ post, accountId })
      ? { onRateInteresting: handleLike, onHideUninteresting: handleHide } : undefined,
    hidden: isHidden ? {
      isSending, confirmation, onUndo: handleUndo, onConfirm: handleConfirm, onPassed: handlePassed,
    } : undefined,
  };
}
