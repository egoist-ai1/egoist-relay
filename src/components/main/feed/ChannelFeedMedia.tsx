import { useEffect, useRef, useState } from '../../../lib/teact/teact';
import { getActions, getGlobal, withGlobal } from '../../../global';

import type {
  ApiPageCaption, ApiPhoto, ApiVideo, ApiWebPageFull,
} from '../../../api/types';
import type { ObserveFn } from '../../../hooks/useIntersectionObserver';
import type { MediaViewerPageBlock, MediaViewerPageMedia } from '../../../types';
import type { ChannelFeedPost } from './channelFeed';
import { MediaViewerOrigin } from '../../../types';

import {
  getMediaHash, getMediaThumbUri, getPhotoFullDimensions, getVideoDimensions,
} from '../../../global/helpers';
import {
  selectActiveRestrictionReasons, selectChat, selectFullWebPageFromMessage, selectTabState,
} from '../../../global/selectors';
import buildClassName from '../../../util/buildClassName';
import { formatMediaDuration } from '../../../util/dates/oldDateFormat';
import * as mediaLoader from '../../../util/mediaLoader';
import { getServerTime } from '../../../util/serverTime';
import stopEvent from '../../../util/stopEvent';
import { canPreviewChannelFeedMessage } from './channelFeed';

import { useIsIntersecting } from '../../../hooks/useIntersectionObserver';
import useLang from '../../../hooks/useLang';
import useMediaWithLoadProgress from '../../../hooks/useMediaWithLoadProgress';
import useUniqueId from '../../../hooks/useUniqueId';

import styles from './ChannelFeedMedia.module.scss';

type OwnProps = {
  compact?: boolean;
  post: ChannelFeedPost;
  active: boolean;
  accountId: string | number;
  observe?: ObserveFn;
  onOpenPost?: NoneToVoidFunction;
};

type StateProps = {
  isChatRestricted: boolean;
  isChatProtected: boolean;
  webPage?: ApiWebPageFull;
  ignoredRestrictionReasons?: string[];
};

type FeedMedia = ApiPhoto | ApiVideo;

type Entry = {
  key: string;
  media: FeedMedia;
};

type GalleryProps = {
  compact?: boolean;
  active: boolean;
  entries: Entry[];
  isProtected: boolean;
  observe?: ObserveFn;
  onOpenPost?: NoneToVoidFunction;
};

type TileProps = {
  opensPost?: boolean;
  active: boolean;
  sourceId: string;
  media: FeedMedia;
  isInAlbum: boolean;
  isHiddenBySpoiler: boolean;
  observe?: ObserveFn;
  onClick: NoneToVoidFunction;
};

const EMPTY_CAPTION: ApiPageCaption = { text: { type: 'empty' }, credit: { type: 'empty' } };
const DEFAULT_ASPECT_RATIO = 4 / 3;

function ChannelFeedMedia({
  post, active, accountId, compact, observe, onOpenPost, isChatRestricted, isChatProtected, webPage,
}: OwnProps & StateProps) {
  if (isChatRestricted) return undefined;
  const global = getGlobal();
  const now = getServerTime();
  const messages = post.albumMessages || [post.message];
  const entries = messages.flatMap((message): Entry[] => {
    const { content, restrictionReasons, ttlPeriod } = message;
    if (!canPreviewChannelFeedMessage(message)
      || (ttlPeriod && message.date + ttlPeriod <= now)
      || (restrictionReasons?.length && selectActiveRestrictionReasons(global, restrictionReasons).length)) return [];
    const webMedia = webPage && webPage.id === content.webPage?.id ? webPage.video || webPage.photo : undefined;
    const media = content.video || content.photo || webMedia;
    if (!media || (media.mediaType === 'video' && media.isRound)) return [];
    return [{ key: `${message.id}:${media.mediaType}:${media.id}`, media }];
  });

  if (!entries.length) return undefined;

  return (
    <Gallery
      key={`${accountId}:${post.key}`}
      active={active}
      entries={entries}
      compact={compact}
      observe={observe}
      onOpenPost={onOpenPost}
      isProtected={Boolean(isChatProtected || post.message.isProtected || post.chat.isProtected
        || post.message.ttlPeriod || post.albumMessages?.some((message) => message.isProtected || message.ttlPeriod))}
    />
  );
}

function Gallery({ active, entries, isProtected, compact, observe, onOpenPost }: GalleryProps) {
  const sourcePrefix = useUniqueId();
  const viewerRef = useRef<MediaViewerPageMedia>();
  const [revealed, setRevealed] = useState<Set<string>>(() => new Set());
  const mediaSignature = entries.map(({ key, media }) => `${key}:${Boolean(media.isSpoiler)}`).join(',');

  useEffect(() => {
    if (!active) return undefined;
    return () => {
      const opened = viewerRef.current;
      viewerRef.current = undefined;
      if (opened && selectTabState(getGlobal())?.mediaViewer.pageMedia === opened) {
        getActions().closeMediaViewer();
      }
    };
  }, [active, isProtected, mediaSignature]);

  const getSourceId = ({ key }: Entry) => `feed-media-${sourcePrefix}-${key}`;

  function openMedia(entry: Entry) {
    if (!active) return;
    if (entry.media.isSpoiler && !revealed.has(entry.key)) {
      setRevealed(new Set([...revealed, entry.key]));
      return;
    }

    const visibleEntries = entries.filter(({ key, media }) => !media.isSpoiler || revealed.has(key));
    const mediaIndex = visibleEntries.indexOf(entry);
    const pageMedia = {
      blocks: visibleEntries.map(({ media }): MediaViewerPageBlock => (
        media.mediaType === 'photo' ? { type: 'photo', photo: media, caption: EMPTY_CAPTION }
          : { type: 'video', video: media, caption: EMPTY_CAPTION }
      )),
      sourceIds: visibleEntries.map(getSourceId),
      returnFocusId: getSourceId(entry),
      isProtected,
    };
    viewerRef.current = pageMedia;
    getActions().openMediaViewer({ origin: MediaViewerOrigin.IVPageBlock, mediaIndex, pageMedia });
  }

  const isInAlbum = !compact && entries.length > 1;
  return (
    <div
      className={buildClassName(
        styles.gallery, compact && styles.compact, isInAlbum && styles.album,
        isProtected && styles.protected, isProtected && 'hide-on-print',
      )}
      onContextMenu={isProtected ? stopEvent : undefined}
      onCopy={isProtected ? stopEvent : undefined}
    >
      {(compact ? entries.slice(0, 1) : entries).map((entry) => (
        <MediaTile
          key={`${entry.key}:${Boolean(entry.media.isSpoiler)}`}
          active={active}
          sourceId={getSourceId(entry)}
          media={entry.media}
          isInAlbum={isInAlbum}
          opensPost={Boolean(compact && onOpenPost)}
          isHiddenBySpoiler={Boolean(entry.media.isSpoiler && !revealed.has(entry.key))}
          observe={observe}
          onClick={compact && onOpenPost ? onOpenPost : () => openMedia(entry)}
        />
      ))}
    </div>
  );
}

function MediaTile({
  active, sourceId, media, isInAlbum, isHiddenBySpoiler, opensPost, observe, onClick,
}: TileProps) {
  const lang = useLang();
  const tileRef = useRef<HTMLDivElement>();
  const isIntersecting = useIsIntersecting(tileRef, observe);
  const [failedImages, setFailedImages] = useState<Set<string>>(() => new Set());
  const isVideo = media.mediaType === 'video';
  const canLoadPreview = active && isIntersecting && !isHiddenBySpoiler;
  const hasPoster = !isVideo || Boolean(media.previewPhotoSizes?.length);
  const previewHash = !isHiddenBySpoiler && hasPoster ? getMediaHash(media, 'preview') : undefined;
  const localPreview = !isHiddenBySpoiler ? (isVideo ? media.previewBlobUrl : media.blobUrl) : undefined;
  const { mediaData, hasLoadError, retryLoad } = useMediaWithLoadProgress(
    previewHash, !canLoadPreview || Boolean(localPreview),
  );
  const decodedPreview = localPreview || mediaData;
  const hasDecodeError = Boolean(decodedPreview && failedImages.has(decodedPreview));
  const thumbnail = isHiddenBySpoiler ? undefined : getMediaThumbUri(media);
  const hasThumbnail = thumbnail && !failedImages.has(thumbnail);
  const image = (!hasDecodeError && decodedPreview) || (hasThumbnail ? thumbnail : undefined);
  const canRetry = Boolean(previewHash && !localPreview && (hasLoadError || hasDecodeError));
  const dimensions = isVideo ? getVideoDimensions(media) : getPhotoFullDimensions(media);
  const aspectRatio = dimensions?.height && dimensions.width > 0
    ? dimensions.width / dimensions.height : DEFAULT_ASPECT_RATIO;
  const isRussian = /^ru(?:-|$)/i.test(lang.code);
  const mediaLabel = lang(isVideo ? 'AttachVideo' : 'AttachPhoto');
  const revealLabel = isRussian ? 'Показать спойлер' : 'Reveal spoiler';
  const openPostLabel = isRussian ? 'Открыть публикацию' : 'Open post';

  async function retryPreview() {
    if (hasDecodeError && previewHash && decodedPreview) {
      await mediaLoader.unload(previewHash);
      setFailedImages((oldImages) => {
        const nextImages = new Set(oldImages);
        nextImages.delete(decodedPreview);
        return nextImages;
      });
    }
    retryLoad();
  }

  return (
    <div
      ref={tileRef}
      className={styles.tile}
      style={isInAlbum ? undefined : `--feed-media-ratio: ${aspectRatio}`}
    >
      <button
        type="button"
        id={sourceId}
        className={styles.mediaButton}
        data-feed-media={media.id}
        aria-label={opensPost ? openPostLabel : isHiddenBySpoiler ? revealLabel : mediaLabel}
        aria-haspopup={isHiddenBySpoiler || opensPost ? undefined : 'dialog'}
        onClick={onClick}
      >
        {image && (
          <img
            src={image}
            alt=""
            draggable={false}
            decoding="async"
            className={styles.preview}
            onError={() => setFailedImages((oldImages) => new Set([...oldImages, image]))}
          />
        )}
        {isHiddenBySpoiler && !opensPost && <span className={styles.badge}>{revealLabel}</span>}
        {!isHiddenBySpoiler && isVideo && (
          <span className={styles.duration}>{formatMediaDuration(media.duration)}</span>
        )}
        {!opensPost && !isVideo && !image && !isHiddenBySpoiler && !previewHash && (
          <span className={styles.badge}>{mediaLabel}</span>
        )}
      </button>
      {canRetry && (
        <button
          type="button"
          className={styles.retry}
          title={lang('RelayMediaLoadFailed')}
          onClick={retryPreview}
        >
          {lang('RelayRetry')}
        </button>
      )}
    </div>
  );
}

export default withGlobal<OwnProps>((global, { post }): Complete<StateProps> => {
  const currentChat = selectChat(global, post.chat.id);
  const isChatRestricted = Boolean(currentChat?.isRestricted || currentChat?.isForbidden
    || post.chat.isRestricted || post.chat.isForbidden
    || selectActiveRestrictionReasons(global, currentChat?.restrictionReasons ?? post.chat.restrictionReasons).length);
  return {
    isChatRestricted,
    isChatProtected: Boolean(currentChat?.isProtected),
    webPage: selectFullWebPageFromMessage(global, post.message),
    // Смена исключений пересчитывает доступность элементов альбома
    ignoredRestrictionReasons: global.appConfig.ignoreRestrictionReasons,
  };
})(ChannelFeedMedia);
