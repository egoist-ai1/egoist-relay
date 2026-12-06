import { useEffect, useState } from '../../../lib/teact/teact';

import type { GlobalState } from '../../../global/types';

import { selectIsCurrentUserFrozen } from '../../../global/selectors';
import { openSystemFilesDialog } from '../../../util/systemFilesDialog';

import useSelector from '../../../hooks/data/useSelector';
import useLastCallback from '../../../hooks/useLastCallback';

export default function useStoryPublisher() {
  const canPublish = useSelector(selectCanPublishStory);
  const [selectedFile, setSelectedFile] = useState<File>();

  const handleFileChange = useLastCallback((event: Event) => {
    if (!canPublish || !(event.target instanceof HTMLInputElement)) return;
    const file = event.target.files?.[0];
    if (file) setSelectedFile(file);
  });

  const openStoryPublisher = useLastCallback(() => {
    if (canPublish) openSystemFilesDialog('image/*,video/*', handleFileChange, true);
  });

  const closeStoryPublisher = useLastCallback(() => setSelectedFile(undefined));

  useEffect(() => {
    if (!canPublish) closeStoryPublisher();
  }, [canPublish, closeStoryPublisher]);

  return {
    storyFile: canPublish ? selectedFile : undefined,
    onCreateStory: canPublish ? openStoryPublisher : undefined,
    closeStoryPublisher,
  };
}

function selectCanPublishStory(global: GlobalState) {
  return Boolean(global.currentUserId) && !selectIsCurrentUserFrozen(global) && !global.passcode.isScreenLocked;
}
