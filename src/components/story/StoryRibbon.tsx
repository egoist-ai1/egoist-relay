import { memo, useRef } from '../../lib/teact/teact';
import { withGlobal } from '../../global';

import type { ApiChat, ApiUser } from '../../api/types';
import type { GlobalState } from '../../global/types';

import buildClassName from '../../util/buildClassName';

import { getIsMobile } from '../../hooks/useAppLayout';
import useHorizontalScroll from '../../hooks/useHorizontalScroll';
import useLang from '../../hooks/useLang';

import Icon from '../common/icons/Icon';
import StoryRibbonButton from './StoryRibbonButton';

import styles from './StoryRibbon.module.scss';

interface OwnProps {
  isArchived?: boolean;
  className?: string;
  isClosing?: boolean;
  onCreateStory?: NoneToVoidFunction;
}

interface StateProps {
  orderedPeerIds: string[];
  stealthModeActiveUntil?: number;
  usersById: Record<string, ApiUser>;
  chatsById: Record<string, ApiChat>;
}

function StoryRibbon({
  isArchived,
  className,
  orderedPeerIds,
  stealthModeActiveUntil,
  usersById,
  chatsById,
  isClosing,
  onCreateStory,
}: OwnProps & StateProps) {
  const lang = useLang();
  const createStoryLabel = lang('StoryRibbonCreate');

  const fullClassName = buildClassName(
    styles.root,
    isClosing && styles.closing,
    className,
    'no-scrollbar',
  );

  const ref = useRef<HTMLDivElement>();

  useHorizontalScroll(ref, getIsMobile());

  return (
    <div
      ref={ref}
      id="StoryRibbon"
      className={fullClassName}
      dir={lang.isRtl ? 'rtl' : undefined}
    >
      {onCreateStory && (
        <button
          type="button"
          className={buildClassName(styles.peer, styles.addStoryPeer)}
          onClick={onCreateStory}
          aria-label={createStoryLabel}
          title={createStoryLabel}
        >
          <span className={styles.addStoryCircle}>
            <Icon name="add" className={styles.addStoryIcon} />
          </span>
          <span className={styles.name}>{lang('Create')}</span>
        </button>
      )}

      {orderedPeerIds.map((peerId) => {
        const peer = usersById[peerId] || chatsById[peerId];

        if (!peer) {
          return undefined;
        }

        return (
          <StoryRibbonButton
            key={peerId}
            peer={peer}
            isArchived={isArchived}
            stealthModeActiveUntil={stealthModeActiveUntil}
          />
        );
      })}
    </div>
  );
}

export function selectHasStoryRibbonPeers(global: GlobalState, isArchived?: boolean) {
  const { orderedPeerIds } = global.stories;
  const peerIds = isArchived ? orderedPeerIds.archived : orderedPeerIds.active;
  return peerIds.some((peerId) => global.users.byId[peerId] || global.chats.byId[peerId]);
}

export default memo(withGlobal<OwnProps>(
  (global, { isArchived }): Complete<StateProps> => {
    const { orderedPeerIds: { active, archived } } = global.stories;
    const usersById = global.users.byId;
    const chatsById = global.chats.byId;

    const stealthMode = global.stories.stealthMode;

    return {
      orderedPeerIds: isArchived ? archived : active,
      stealthModeActiveUntil: stealthMode.activeUntil,
      usersById,
      chatsById,
    };
  },
)(StoryRibbon));
