import { memo, useMemo, useRef, useState } from '../../../lib/teact/teact';

import type { ApiFormattedText } from '../../../api/types';
import type { ChannelFeedPost } from './channelFeed';
import { ApiMessageEntityTypes } from '../../../api/types';

import { requestNextMutation } from '../../../lib/fasterdom/fasterdom';
import { getChannelFeedStrings } from './channelFeedStrings';

import useLang from '../../../hooks/useLang';
import useLastCallback from '../../../hooks/useLastCallback';

import MessageText from '../../common/MessageText';

import styles from './ChannelFeedPostActions.module.scss';

type OwnProps = {
  post: ChannelFeedPost;
};

type TextSegment = {
  start: number;
  end: number;
  isSpoiler?: boolean;
};

const CLIPPABLE_ENTITIES = new Set<string>([
  ApiMessageEntityTypes.Bold,
  ApiMessageEntityTypes.Italic,
  ApiMessageEntityTypes.Strike,
  ApiMessageEntityTypes.Underline,
  ApiMessageEntityTypes.Blockquote,
  ApiMessageEntityTypes.Code,
  ApiMessageEntityTypes.Pre,
]);

function getTextSegments({ text, entities }: ApiFormattedText) {
  const regions = (entities || []).filter(({ type }) => type === ApiMessageEntityTypes.Spoiler)
    .map(({ offset, length }) => ({ start: Math.max(0, offset), end: Math.min(offset + length, text.length) }))
    .filter(({ start, end }) => start < end)
    .sort((a, b) => a.start - b.start);

  const spoilers: TextSegment[] = [];
  for (const { start, end } of regions) {
    const previous = spoilers[spoilers.length - 1];
    if (previous && previous.end > start) previous.end = Math.max(previous.end, end);
    else spoilers.push({ start, end, isSpoiler: true });
  }

  const segments: TextSegment[] = [];
  let start = 0;
  for (const spoiler of spoilers) {
    if (start < spoiler.start) segments.push({ start, end: spoiler.start });
    segments.push(spoiler);
    start = spoiler.end;
  }
  if (start < text.length) segments.push({ start, end: text.length });
  return segments;
}

function sliceText({ text, entities }: ApiFormattedText, { start, end }: TextSegment): ApiFormattedText {
  return {
    text: text.slice(start, end),
    entities: entities?.flatMap((entity) => {
      if (entity.type === ApiMessageEntityTypes.Spoiler) return [];
      const entityEnd = entity.offset + entity.length;
      const clippedOffset = Math.max(entity.offset, start);
      const clippedEnd = Math.min(entityEnd, end);
      if (clippedOffset >= clippedEnd) return [];
      // Ссылки и упоминания могут содержать скрытый адрес вне видимой подписи.
      if ((clippedOffset !== entity.offset || clippedEnd !== entityEnd) && !CLIPPABLE_ENTITIES.has(entity.type)) {
        return [];
      }
      return [{ ...entity, offset: clippedOffset - start, length: clippedEnd - clippedOffset }];
    }),
  };
}

function ChannelFeedPostText({ post }: OwnProps) {
  const lang = useLang();
  const { chat, message } = post;
  const { text, ttlSeconds, paidMedia } = message.content;
  const segments = useMemo(() => text && getTextSegments(text).map((segment) => ({
    ...segment, formatted: sliceText(text, segment),
  })), [text]);
  const [revealState, setRevealState] = useState<{ text: ApiFormattedText; starts: number[] }>();
  const revealedStarts = revealState?.text === text ? revealState?.starts : undefined;
  const revealedRef = useRef<HTMLSpanElement>();
  const latestStart = revealedStarts?.[revealedStarts.length - 1];

  const reveal = useLastCallback((start: number) => {
    if (!text) return;
    setRevealState({ text, starts: [...(revealedStarts || []), start] });
    requestNextMutation(() => revealedRef.current?.focus({ preventScroll: true }));
  });

  if (!text?.text || ttlSeconds !== undefined || paidMedia) return undefined;
  const isProtected = chat.isProtected || message.isProtected;
  const spoilerLabel = getChannelFeedStrings(lang.code).spoiler;

  return (
    <div className={styles.text} dir="auto">
      {segments?.map((segment) => {
        const { start, isSpoiler, formatted } = segment;
        if (isSpoiler && !revealedStarts?.includes(start)) {
          return (
            <button key={start} type="button" className={styles.spoiler} onClick={() => reveal(start)}>
              {spoilerLabel}
            </button>
          );
        }
        return (
          <span key={start} ref={start === latestStart ? revealedRef : undefined} tabIndex={isSpoiler ? -1 : undefined}>
            <MessageText messageOrStory={message} forcedText={formatted} isProtected={isProtected} canBeEmpty />
          </span>
        );
      })}
    </div>
  );
}

export default memo(ChannelFeedPostText);
