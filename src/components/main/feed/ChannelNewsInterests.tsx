import { memo, useEffect, useState } from '../../../lib/teact/teact';

import type { ChannelNewsInterestController } from './useChannelNewsInterests';

import { getChannelNewsToolStrings } from './channelNewsToolStrings';

import useLang from '../../../hooks/useLang';
import useLastCallback from '../../../hooks/useLastCallback';

import CustomEmoji from '../../common/CustomEmoji';
import Button from '../../ui/Button';
import Modal from '../../ui/Modal';

import styles from './ChannelNewsTools.module.scss';

type OwnProps = {
  interests: ChannelNewsInterestController;
  isInline?: boolean;
  onSaved?: NoneToVoidFunction;
  onClose?: NoneToVoidFunction;
};

const SAVE_DELAY = 3000;

function ChannelNewsInterests({
  interests, isInline, onSaved, onClose,
}: OwnProps) {
  const { code } = useLang();
  const strings = getChannelNewsToolStrings(code);
  const [draft, setDraft] = useState<number[]>();
  const { data, isLoading, isSaving, loadFailed, saveFailed } = interests;
  const selected = draft || data?.selected || [];
  const isDirty = Boolean(draft && data && (
    draft.length !== data.selected.length || draft.some((id) => !data.selected.includes(id))
  ));

  const save = useLastCallback(async () => {
    if (!isDirty || isSaving || !draft) return true;
    const saved = await interests.save(draft);
    if (saved) onSaved?.();
    return saved;
  });

  useEffect(() => {
    if (isInline || !isDirty || isSaving || saveFailed) return undefined;
    const timeout = window.setTimeout(() => void save(), SAVE_DELAY);
    return () => window.clearTimeout(timeout);
  }, [draft, isDirty, isInline, isSaving, save, saveFailed]);

  const handleClose = useLastCallback(() => {
    if (!saveFailed) void save();
    onClose?.();
  });

  if (isInline && (loadFailed || data?.selected.length || !data?.categories.length)) return undefined;

  const body = (
    <>
      {isLoading && !data && <p role="status">{strings.loading}</p>}
      {!isLoading && (!data?.categories.length || loadFailed) && (
        <div role="status">
          <p>{strings.loadError}</p>
          <Button size="smaller" color="translucent" onClick={() => void interests.reload()}>{strings.retry}</Button>
        </div>
      )}
      {data?.categories.length ? (
        <div className={styles.categories}>
          {data.categories.map((category) => {
            const isSelected = selected.includes(category.id);
            return (
              <button
                key={category.id}
                className={styles.category}
                type="button"
                aria-pressed={isSelected}
                disabled={isSaving}
                onClick={() => setDraft(isSelected
                  ? selected.filter((id) => id !== category.id) : [...selected, category.id])}
              >
                {category.emojiDocumentId ? (
                  <span aria-hidden="true">
                    <CustomEmoji documentId={category.emojiDocumentId} size={16} />
                  </span>
                ) : category.emoji ? <span aria-hidden="true">{category.emoji}</span> : undefined}
                {category.title}
              </button>
            );
          })}
        </div>
      ) : undefined}
      {saveFailed && (
        <div role="alert">
          <p>{strings.saveError}</p>
          {!isInline && (
            <Button size="smaller" color="translucent" onClick={() => void save()}>{strings.retry}</Button>
          )}
        </div>
      )}
    </>
  );

  if (isInline) {
    return (
      <section className={styles.interests} aria-label={strings.chooseInterests}>
        <h2 className={styles.title}>{strings.chooseInterests}</h2>
        {body}
        {Boolean(selected.length) && (
          <Button
            className={styles.save}
            size="smaller"
            disabled={isSaving}
            onClick={() => void save()}
          >
            {strings.saveInterests}
          </Button>
        )}
      </section>
    );
  }

  return (
    <Modal isOpen isNativeDialog title={strings.interests} onClose={handleClose}>
      {body}
      <Button
        className={styles.save}
        size="smaller"
        onClick={handleClose}
      >
        {strings.close}
      </Button>
    </Modal>
  );
}

export default memo(ChannelNewsInterests);
