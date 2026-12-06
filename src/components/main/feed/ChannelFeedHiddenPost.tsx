import { memo, useEffect, useRef } from '../../../lib/teact/teact';

import type { ChannelFeedPost } from './channelFeed';
import type { ChannelFeedHiddenPostState } from './useChannelFeedRatings';

import useLang from '../../../hooks/useLang';

import styles from './ChannelFeedHiddenPost.module.scss';

type Props = {
  post: ChannelFeedPost;
  active: boolean;
  hidden: ChannelFeedHiddenPostState;
};

function ChannelFeedHiddenPost({ post, active, hidden }: Props) {
  const { code } = useLang();
  const isRussian = /^ru(?:-|$)/i.test(code);
  const { title } = post.chat;
  const {
    onUndo, onConfirm, onPassed, isSending, confirmation,
  } = hidden;
  const rootRef = useRef<HTMLDivElement>();
  const undoRef = useRef<HTMLButtonElement>();
  const hasFocusMovedRef = useRef(false);

  useEffect(() => {
    const root = rootRef.current;
    if (!active || !root || typeof IntersectionObserver === 'undefined') return undefined;
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting) onPassed();
    }, { root: root.closest('[role="tabpanel"]') });
    observer.observe(root);
    return () => observer.disconnect();
  }, [active, onPassed]);

  useEffect(() => {
    if (!active || hasFocusMovedRef.current || !undoRef.current) return;
    hasFocusMovedRef.current = true;
    undoRef.current.focus({ preventScroll: true });
  }, [active]);

  const hiddenTitle = isRussian ? 'Публикация скрыта' : 'Post hidden';
  const fromChannel = isRussian
    ? `Не показывать публикации канала «${title}»` : `Don’t show posts from “${title}”`;
  const fewer = isRussian ? 'Будет меньше похожих публикаций.' : 'You’ll see fewer posts like this.';
  const fromChannelConfirmed = isRussian
    ? `Публикации канала «${title}» больше не будут показаны.` : `You won’t see posts from “${title}”.`;

  return (
    <div className={styles.cover} ref={rootRef} aria-busy={isSending}>
      {confirmation ? (
        <p className={styles.title} role="status">{confirmation === 'channel' ? fromChannelConfirmed : fewer}</p>
      ) : (
        <>
          <div className={styles.header}>
            <p className={styles.title} role="status">{hiddenTitle}</p>
            <button
              ref={undoRef}
              type="button"
              className={styles.undo}
              disabled={isSending}
              onClick={onUndo}
            >
              {isRussian ? 'Отменить' : 'Undo'}
            </button>
          </div>
          <button
            type="button"
            className={styles.option}
            disabled={isSending}
            onClick={() => onConfirm(true)}
          >
            {fromChannel}
          </button>
          <button
            type="button"
            className={styles.option}
            disabled={isSending}
            onClick={() => onConfirm(false)}
          >
            {isRussian ? 'Не показывать похожие публикации' : 'Don’t show posts like this'}
          </button>
        </>
      )}
    </div>
  );
}

export default memo(ChannelFeedHiddenPost);
