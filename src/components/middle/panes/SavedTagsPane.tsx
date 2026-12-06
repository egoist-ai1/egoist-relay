import type { FC } from '../../../lib/teact/teact';
import { memo, useEffect, useMemo } from '../../../lib/teact/teact';
import { getActions, withGlobal } from '../../../global';

import type { ApiReaction, ApiSavedReactionTag } from '../../../api/types';
import type { ThreadId } from '../../../types';
import { MAIN_THREAD_ID } from '../../../api/types';

import { getReactionKey } from '../../../global/helpers';
import { selectIsChatWithSelf, selectIsCurrentUserPremium } from '../../../global/selectors';
import buildClassName from '../../../util/buildClassName';

import useFrozenProps from '../../../hooks/useFrozenProps';
import useLastCallback from '../../../hooks/useLastCallback';
import useHeaderPane, { type PaneState } from '../hooks/useHeaderPane';

import SavedTagButton from '../message/reactions/SavedTagButton';

import styles from './SavedTagsPane.module.scss';

type OwnProps = {
  chatId: string;
  threadId: ThreadId;
  onPaneStateChange?: (state: PaneState) => void;
};

type StateProps = {
  isSavedMessages: boolean;
  isCurrentUserPremium: boolean;
  savedTags?: Record<string, ApiSavedReactionTag>;
};

const SavedTagsPane: FC<OwnProps & StateProps> = ({
  chatId,
  threadId,
  isSavedMessages,
  isCurrentUserPremium,
  savedTags,
  onPaneStateChange,
}) => {
  const {
    loadSavedReactionTags,
    openMiddleSearch,
    openPremiumModal,
    performMiddleSearch,
    updateMiddleSearch,
  } = getActions();

  const tagsList = useMemo(() => (savedTags ? Object.values(savedTags) : []), [savedTags]);
  const isEnabled = isSavedMessages && threadId === MAIN_THREAD_ID;
  const isOpen = Boolean(isEnabled && tagsList.length);

  const { tagsList: renderingTags } = useFrozenProps({ tagsList }, !isOpen);

  useEffect(() => {
    if (isEnabled && !savedTags) {
      loadSavedReactionTags();
    }
  }, [isEnabled, savedTags]);

  const { ref, shouldRender } = useHeaderPane({
    isOpen,
    measureKey: `${chatId}:${renderingTags.length}`,
    withResizeObserver: true,
    onStateChange: onPaneStateChange,
  });

  const handleSelectTag = useLastCallback((tag: ApiReaction) => {
    if (!isCurrentUserPremium) {
      openPremiumModal({ initialSection: 'saved_tags' });
      return;
    }
    openMiddleSearch();
    updateMiddleSearch({ chatId, threadId, update: { savedTag: tag } });
    performMiddleSearch({ chatId, threadId });
  });

  if (!shouldRender || !renderingTags.length) return undefined;

  return (
    <div ref={ref} className={buildClassName(styles.root, 'no-scrollbar')}>
      {renderingTags.map((tag) => (
        <SavedTagButton
          key={getReactionKey(tag.reaction)}
          containerId="saved-tags-pane"
          reaction={tag.reaction}
          tag={tag}
          withCount
          isDisabled={!isCurrentUserPremium}
          onClick={handleSelectTag}
        />
      ))}
    </div>
  );
};

export default memo(withGlobal<OwnProps>((global, { chatId }): Complete<StateProps> => ({
  isSavedMessages: selectIsChatWithSelf(global, chatId),
  isCurrentUserPremium: selectIsCurrentUserPremium(global),
  savedTags: global.savedReactionTags?.byKey,
}))(SavedTagsPane));
