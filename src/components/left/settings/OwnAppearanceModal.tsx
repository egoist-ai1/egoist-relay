import type { FC } from '../../../lib/teact/teact';
import { memo, useEffect, useState } from '../../../lib/teact/teact';
import { getActions, withGlobal } from '../../../global';

import type { ApiUser } from '../../../api/types';
import type { GlobalState } from '../../../global/types';

import { selectIsCurrentUserPremium, selectTheme, selectUser } from '../../../global/selectors';

import useLang from '../../../hooks/useLang';
import useLastCallback from '../../../hooks/useLastCallback';
import useUniqueId from '../../../hooks/useUniqueId';

import Button from '../../ui/Button';
import InputText from '../../ui/InputText';
import Modal from '../../ui/Modal';
import Radio from '../../ui/Radio';

import styles from './OwnAppearanceModal.module.scss';

type OwnProps = {
  isOpen: boolean;
  onClose: NoneToVoidFunction;
};

type StateProps = Pick<GlobalState, 'peerColors'> & {
  currentUser?: ApiUser;
  isDark: boolean;
  isPremium: boolean;
};

const OwnAppearanceModal: FC<OwnProps & StateProps> = ({
  isOpen,
  peerColors,
  currentUser,
  isDark,
  isPremium,
  onClose,
}) => {
  const { loadPeerColors, openPremiumModal, updateAccountColor } = getActions();
  const lang = useLang();
  const choiceName = useUniqueId();
  const [target, setTarget] = useState<'general' | 'profile'>('general');
  const [selectedColorId, setSelectedColorId] = useState<number>();
  const [backgroundEmojiId, setBackgroundEmojiId] = useState('');
  const [isSaving, setIsSaving] = useState(false);

  const currentPeerColor = target === 'profile' ? currentUser?.profileColor : currentUser?.color;
  const activeRegular = currentPeerColor?.type === 'regular' ? currentPeerColor : undefined;

  useEffect(() => {
    if (!isOpen) return;
    loadPeerColors();
    setSelectedColorId(activeRegular?.color);
    setBackgroundEmojiId(activeRegular?.backgroundEmojiId || '');
  }, [isOpen, target, activeRegular?.color, activeRegular?.backgroundEmojiId]);

  const handleSave = useLastCallback(() => {
    if (!isPremium) {
      openPremiumModal();
      return;
    }
    setIsSaving(true);
    updateAccountColor({
      forProfile: target === 'profile',
      colorId: selectedColorId,
      backgroundEmojiId: backgroundEmojiId.trim() || undefined,
      onComplete: (ok) => {
        setIsSaving(false);
        if (ok) onClose();
      },
    });
  });

  const paletteMap = target === 'profile' ? peerColors?.profile : peerColors?.general;
  const options = Object.entries(paletteMap || {}).flatMap(([id, palette]) => {
    const colorId = Number(id);
    const activeSet = (isDark && palette.darkColors) || palette.colors;
    const colors: string[] | undefined = Array.isArray(activeSet) ? activeSet : activeSet?.paletteColors;
    if (!Number.isInteger(colorId) || palette.isHidden || !colors?.length) return [];
    return [{ colorId, colors }];
  });

  return (
    <Modal
      isOpen={isOpen}
      title={lang('RelayOwnAppearance')}
      hasCloseButton={!isSaving}
      isSlim
      onClose={onClose}
    >
      <div className={styles.tabs}>
        <Button
          size="tiny"
          color={target === 'general' ? 'primary' : 'translucent'}
          disabled={isSaving}
          onClick={() => setTarget('general')}
        >
          {lang('RelayOwnNameColor')}
        </Button>
        <Button
          size="tiny"
          color={target === 'profile' ? 'primary' : 'translucent'}
          disabled={isSaving}
          onClick={() => setTarget('profile')}
        >
          {lang('RelayOwnProfileColor')}
        </Button>
      </div>
      <div className={styles.options}>
        <Radio
          name={choiceName}
          label={lang('RelayChatProfileColorDefault')}
          checked={selectedColorId === undefined}
          disabled={isSaving}
          onChange={() => setSelectedColorId(undefined)}
        />
        {options.map(({ colorId, colors }, index) => (
          <Radio
            key={colorId}
            name={choiceName}
            checked={colorId === selectedColorId}
            disabled={isSaving}
            label={(
              <span className={styles.label}>
                <span className={styles.colors} aria-hidden="true">
                  {colors.map((color, position) => (
                    <span key={position} className={styles.sample} style={`background-color: ${color}`} />
                  ))}
                </span>
                {lang('RelayChatProfileColorChoice', { number: index + 1 })}
              </span>
            )}
            onChange={() => setSelectedColorId(colorId)}
          />
        ))}
      </div>
      <InputText
        label={lang('RelayOwnBgEmojiId')}
        value={backgroundEmojiId}
        disabled={isSaving}
        onChange={(e) => setBackgroundEmojiId(e.currentTarget.value.replace(/\D/g, ''))}
      />
      <div className="dialog-buttons">
        <Button disabled={isSaving} color="translucent" onClick={onClose}>{lang('Cancel')}</Button>
        <Button disabled={isSaving} isLoading={isSaving} onClick={handleSave}>{lang('Save')}</Button>
      </div>
    </Modal>
  );
};

export default memo(withGlobal<OwnProps>((global): Complete<StateProps> => ({
  peerColors: global.peerColors,
  currentUser: global.currentUserId ? selectUser(global, global.currentUserId) : undefined,
  isDark: selectTheme(global) === 'dark',
  isPremium: selectIsCurrentUserPremium(global),
}))(OwnAppearanceModal));
