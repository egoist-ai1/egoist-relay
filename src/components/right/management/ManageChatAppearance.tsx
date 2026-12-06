import { memo, useRef, useState } from '../../../lib/teact/teact';
import { getActions, withGlobal } from '../../../global';

import type { ApiChat } from '../../../api/types';
import type { GlobalState } from '../../../global/types';

import { canEditChatProfileColor, getChatProfileColorMinLevel } from '../../../global/helpers/chatAppearance';
import { selectChat, selectIsCurrentUserFrozen, selectTheme } from '../../../global/selectors';

import useLang from '../../../hooks/useLang';
import useLastCallback from '../../../hooks/useLastCallback';
import useUniqueId from '../../../hooks/useUniqueId';

import Button from '../../ui/Button';
import InputText from '../../ui/InputText';
import ListItem from '../../ui/ListItem';
import Modal from '../../ui/Modal';
import Radio from '../../ui/Radio';

import styles from './ManageChatAppearance.module.scss';

type OwnProps = { chatId: string };
type StateProps = Pick<GlobalState, 'appConfig' | 'peerColors'> & {
  chat?: ApiChat;
  accountId?: string;
  isDark: boolean;
  isFrozen: boolean;
};

const ManageChatAppearance = ({
  chatId, chat, accountId, isDark, isFrozen, appConfig, peerColors,
}: OwnProps & StateProps) => {
  const { loadPeerColors, updateChatProfileColor } = getActions();
  const lang = useLang();
  const choiceName = useUniqueId();
  const [isOpen, setIsOpen] = useState(false);
  const [target, setTarget] = useState<'profile' | 'name'>('profile');
  const [selectedColorId, setSelectedColorId] = useState<number>();
  const [backgroundEmojiId, setBackgroundEmojiId] = useState('');
  const [isSaving, setIsSaving] = useState(false);
  const [error, setError] = useState<'failed' | 'boostsRequired'>();
  const savingRef = useRef(false);
  const isForProfile = target === 'profile';
  const currentPeerColor = isForProfile ? chat?.profileColor : chat?.color;
  const currentColorId = currentPeerColor?.type === 'regular' ? currentPeerColor.color : undefined;
  const currentBgEmojiId = currentPeerColor?.type === 'regular' ? currentPeerColor.backgroundEmojiId || '' : '';
  const configuration = { appConfig, peerColors };
  const boostLevel = chat?.boostLevel ?? 0;
  const selectedMinLevel = chat
    ? (isForProfile ? getChatProfileColorMinLevel(configuration, chat, selectedColorId) : 0)
    : undefined;
  const hasChanged = selectedColorId !== currentColorId || backgroundEmojiId.trim() !== currentBgEmojiId;
  const canSave = hasChanged && selectedMinLevel !== undefined && boostLevel >= selectedMinLevel;

  const handleOpen = useLastCallback(() => {
    setTarget('profile');
    setSelectedColorId(chat?.profileColor?.type === 'regular' ? chat.profileColor.color : undefined);
    setBackgroundEmojiId(chat?.profileColor?.type === 'regular' ? chat.profileColor.backgroundEmojiId || '' : '');
    setError(undefined);
    setIsOpen(true);
    loadPeerColors();
  });

  const handleSwitchTarget = useLastCallback((nextTarget: 'profile' | 'name') => {
    setTarget(nextTarget);
    const peerColor = nextTarget === 'profile' ? chat?.profileColor : chat?.color;
    setSelectedColorId(peerColor?.type === 'regular' ? peerColor.color : undefined);
    setBackgroundEmojiId(peerColor?.type === 'regular' ? peerColor.backgroundEmojiId || '' : '');
    setError(undefined);
  });

  const handleClose = useLastCallback(() => {
    if (!savingRef.current) setIsOpen(false);
  });

  const handleSave = useLastCallback(() => {
    if (!accountId || !canSave || savingRef.current) return;
    savingRef.current = true;
    setIsSaving(true);
    setError(undefined);
    updateChatProfileColor({
      chatId,
      accountId,
      colorId: selectedColorId,
      forProfile: isForProfile,
      backgroundEmojiId: backgroundEmojiId.trim(),
      onComplete: (result) => {
        savingRef.current = false;
        setIsSaving(false);
        setError(result);
        if (!result) setIsOpen(false);
      },
    });
  });

  if (!chat || !accountId || isFrozen || !canEditChatProfileColor(chat)) return undefined;

  const paletteSource = isForProfile ? peerColors?.profile : peerColors?.general;
  const options = Object.entries(paletteSource || {}).flatMap(([id, palette]) => {
    const colorId = Number(id);
    const minLevel = isForProfile ? getChatProfileColorMinLevel(configuration, chat, colorId) : 0;
    const activeSet = (isDark && palette.darkColors) || palette.colors;
    const colors: string[] | undefined = Array.isArray(activeSet) ? activeSet : activeSet?.paletteColors;
    if (!Number.isInteger(colorId) || minLevel === undefined || palette.isHidden || !colors?.length) return [];
    return [{ colorId, colors, minLevel }];
  });
  const defaultMinLevel = isForProfile ? getChatProfileColorMinLevel(configuration, chat) : 0;

  return (
    <>
      <ListItem icon="colorize" onClick={handleOpen}>
        {lang('RelayChatAppearance')}
      </ListItem>
      <Modal
        isOpen={isOpen}
        title={lang('RelayChatProfileColor')}
        hasCloseButton={!isSaving}
        isSlim
        onClose={handleClose}
      >
        <div className={styles.tabs}>
          <Button
            size="tiny"
            color={target === 'profile' ? 'primary' : 'translucent'}
            disabled={isSaving}
            onClick={() => handleSwitchTarget('profile')}
          >
            {lang('RelayOwnProfileColor')}
          </Button>
          <Button
            size="tiny"
            color={target === 'name' ? 'primary' : 'translucent'}
            disabled={isSaving}
            onClick={() => handleSwitchTarget('name')}
          >
            {lang('RelayChatNameColor')}
          </Button>
        </div>
        <div className={styles.options}>
          {defaultMinLevel !== undefined && (
            <Radio
              name={choiceName}
              label={lang('RelayChatProfileColorDefault')}
              checked={selectedColorId === undefined}
              disabled={isSaving || boostLevel < defaultMinLevel}
              isCanCheckedInDisabled
              subLabel={boostLevel < defaultMinLevel
                ? lang('RelayChatProfileColorBoostLevel', { level: defaultMinLevel }) : undefined}
              onChange={() => setSelectedColorId(undefined)}
            />
          )}
          {options.map(({ colorId, colors, minLevel }, index) => (
            <Radio
              key={colorId}
              name={choiceName}
              checked={colorId === selectedColorId}
              disabled={isSaving || boostLevel < minLevel}
              isCanCheckedInDisabled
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
              subLabel={boostLevel < minLevel
                ? lang('RelayChatProfileColorBoostLevel', { level: minLevel }) : undefined}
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
        {!options.length && (
          <p className={styles.status}>{lang('RelayChatProfileColorsUnavailable')}</p>
        )}
        {error && (
          <p className={styles.status} role="alert">
            {lang(error === 'boostsRequired' ? 'RelayChatProfileColorBoostChanged' : 'RelayChatProfileColorSaveFailed')}
          </p>
        )}
        <div className="dialog-buttons">
          <Button disabled={isSaving} color="translucent" onClick={handleClose}>{lang('Cancel')}</Button>
          <Button disabled={!canSave || isSaving} isLoading={isSaving} onClick={handleSave}>{lang('Save')}</Button>
        </div>
      </Modal>
    </>
  );
};

export default memo(withGlobal<OwnProps>((global, { chatId }): Complete<StateProps> => ({
  chat: selectChat(global, chatId),
  accountId: global.currentUserId,
  appConfig: global.appConfig,
  peerColors: global.peerColors,
  isDark: selectTheme(global) === 'dark',
  isFrozen: selectIsCurrentUserFrozen(global),
}))(ManageChatAppearance));
