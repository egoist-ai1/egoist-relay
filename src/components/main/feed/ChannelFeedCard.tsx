import { memo } from '../../../lib/teact/teact';

import type { ObserveFn } from '../../../hooks/useIntersectionObserver';
import type { ChannelFeedPost } from './channelFeed';

import buildClassName from '../../../util/buildClassName';
import stopEvent from '../../../util/stopEvent';
import { canReadChannelFeedMessage } from './channelFeedPermissions';
import { getChannelFeedStrings } from './channelFeedStrings';
import { recordChannelNewsOpen } from './channelNewsMetrics';
import useChannelFeedRatings from './useChannelFeedRatings';
import useChannelFeedRatingSwipe from './useChannelFeedRatingSwipe';

import useLang from '../../../hooks/useLang';

import Avatar from '../../common/Avatar';
import ChannelFeedHiddenPost from './ChannelFeedHiddenPost';
import ChannelFeedMedia from './ChannelFeedMedia';
import ChannelFeedPostActions from './ChannelFeedPostActions';
import ChannelFeedPostText from './ChannelFeedPostText';

import swipeStyles from './ChannelFeedRatingSwipe.module.scss';
import styles from './ChannelFeedScreen.module.scss';

type Props = {
  post: ChannelFeedPost;
  active: boolean;
  accountId: string;
  formatDate: Intl.DateTimeFormat;
  isExpanded: boolean;
  ratingEnabled: boolean;
  surface: 'feed' | 'added' | 'search';
  observe?: ObserveFn;
  onPost: (post: ChannelFeedPost) => boolean | void;
  onRemove: (key: string) => void;
};

function ChannelFeedCard({
  post, active, accountId, formatDate, onPost, isExpanded, ratingEnabled, onRemove, surface, observe,
}: Props) {
  const lang = useLang();
  const { rating, hidden } = useChannelFeedRatings({ post, active, accountId, enabled: ratingEnabled, onRemove });
  const strings = getChannelFeedStrings(lang.code);
  const { message, chat } = post;
  const { content } = message;
  const canRead = canReadChannelFeedMessage(message);
  const hiddenContent = message.isEphemeral || content.ttlSeconds !== undefined
    || Boolean(content.paidMedia || content.invoice);
  const canSwipe = Boolean(active && rating && canRead && !hidden && !hiddenContent);
  const rowRef = useChannelFeedRatingSwipe(canSwipe, (isInteresting) => {
    if (!canSwipe || !rating) return;
    if (isInteresting) rating.onRateInteresting(post);
    else rating.onHideUninteresting(post);
  });
  if (!canRead) return undefined;
  if (hidden) return <ChannelFeedHiddenPost post={post} active={active} hidden={hidden} />;

  const isProtected = chat.isProtected || message.isProtected || hiddenContent;
  const hasEntities = !hiddenContent && Boolean(content.text?.entities?.length);
  const text = hiddenContent ? '' : content.text?.text.trim() || '';
  const hasPreview = !hiddenContent && Boolean(content.photo || content.video || message.groupedId || content.webPage);
  const sourceIsLink = hasEntities || (!text && hasPreview);
  const fallback = content.voice || content.audio ? strings.audio : content.document ? strings.document
    : content.pollId ? strings.poll : strings.post;
  const date = new Date(message.date * 1000);
  function openPost() {
    if (active && onPost(post) !== false) recordChannelNewsOpen({ accountId, post, surface });
  }
  const media = hasPreview && (
    <ChannelFeedMedia
      post={post}
      active={active}
      accountId={accountId}
      compact={!isExpanded}
      observe={observe}
      onOpenPost={openPost}
    />
  );

  return (
    <article
      className={buildClassName(
        styles.post, !isExpanded && styles.compactPost, hasPreview && styles.hasMedia,
        isProtected && styles.protected, isProtected && 'hide-on-print', canSwipe && swipeStyles.swipe,
      )}
      ref={rowRef}
      data-news-post-key={post.key}
      onCopy={isProtected ? stopEvent : undefined}
    >
      <header className={styles.postHeader}>
        <div className={styles.byline}>
          {active && <Avatar peer={chat} size={isExpanded ? 'tiny' : 'micro'} />}
          <div className={styles.source}>
            {sourceIsLink ? (
              <button type="button" className={styles.sourceLink} data-feed-post={post.key} onClick={openPost}>
                {chat.title}
              </button>
            ) : <strong>{chat.title}</strong>}
            <time className={styles.date} dateTime={date.toISOString()}>{formatDate.format(date)}</time>
          </div>
        </div>
        {!hiddenContent && (
          <ChannelFeedPostActions
            post={post}
            accountId={accountId}
            isActive={active}
            rating={rating}
            showViews={isExpanded}
          />
        )}
      </header>
      {!message.isInvertedMedia && media}
      {(!sourceIsLink || hasEntities) && (
        <div className={styles.postText}>
          {hasEntities ? <ChannelFeedPostText post={post} /> : (
            <button type="button" className={styles.postLink} data-feed-post={post.key} onClick={openPost}>
              {text || fallback}
            </button>
          )}
        </div>
      )}
      {message.isInvertedMedia && media}
    </article>
  );
}

export default memo(ChannelFeedCard);
