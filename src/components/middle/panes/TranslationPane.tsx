import type { FC } from '../../../lib/teact/teact';
import { memo } from '../../../lib/teact/teact';
import { getActions, withGlobal } from '../../../global';

import type { TranslationTone } from '../../../types';
import { TRANSLATION_TONES } from '../../../types';

import {
  selectCanTranslateChat,
  selectChat,
  selectChatTranslationLanguagePreference,
  selectIsCurrentUserPremium,
  selectPeerFullInfo,
  selectRequestedChatTranslationLanguage,
  selectRequestedChatTranslationTone,
} from '../../../global/selectors';

import useFrozenProps from '../../../hooks/useFrozenProps';
import useLang from '../../../hooks/useLang';
import useLastCallback from '../../../hooks/useLastCallback';
import useHeaderPane, { type PaneState } from '../hooks/useHeaderPane';

import Icon from '../../common/icons/Icon';
import Button from '../../ui/Button';

import styles from './TranslationPane.module.scss';

type OwnProps = {
  chatId: string;
  onPaneStateChange?: (state: PaneState) => void;
};

type StateProps = {
  canTranslate: boolean;
  isPremium: boolean;
  isTranslationDisabled?: boolean;
  translationLanguage?: string;
  defaultLanguage: string;
  detectedLanguage?: string;
  doNotTranslate: string[];
  currentTone: TranslationTone;
};

type ToneLabel = 'TranslationToneNeutral' | 'TranslationToneFormal' | 'TranslationToneCasual';
const TONE_LABELS: Record<TranslationTone, ToneLabel> = {
  neutral: 'TranslationToneNeutral',
  formal: 'TranslationToneFormal',
  casual: 'TranslationToneCasual',
};

const TranslationPane: FC<OwnProps & StateProps> = ({
  chatId,
  canTranslate,
  isPremium,
  isTranslationDisabled,
  translationLanguage,
  defaultLanguage,
  detectedLanguage,
  doNotTranslate,
  currentTone,
  onPaneStateChange,
}) => {
  const {
    openChatLanguageModal,
    openPremiumModal,
    requestChatTranslation,
    setChatTranslationTone,
    setSettingOption,
    togglePeerTranslations,
  } = getActions();
  const lang = useLang();

  const shouldOffer = canTranslate
    && Boolean(detectedLanguage)
    && !doNotTranslate.includes(detectedLanguage)
    && !isTranslationDisabled;
  const isOpen = Boolean(translationLanguage || shouldOffer);

  const {
    chatId: renderingChatId,
    translationLanguage: renderingLanguage,
    defaultLanguage: renderingDefaultLanguage,
    currentTone: renderingTone,
  } = useFrozenProps({
    chatId,
    translationLanguage,
    defaultLanguage,
    currentTone,
  }, !isOpen);

  const { ref, shouldRender } = useHeaderPane({
    isOpen,
    measureKey: `${chatId}:${Boolean(renderingLanguage)}`,
    withResizeObserver: true,
    onStateChange: onPaneStateChange,
  });

  const handleToggle = useLastCallback(() => {
    if (!isPremium) {
      openPremiumModal({ initialSection: 'translations' });
      return;
    }
    requestChatTranslation({
      chatId: renderingChatId,
      toLanguageCode: renderingLanguage ? undefined : renderingDefaultLanguage,
    });
  });

  const handleCycleTone = useLastCallback(() => {
    const nextIndex = (TRANSLATION_TONES.indexOf(renderingTone) + 1) % TRANSLATION_TONES.length;
    const nextTone = TRANSLATION_TONES[nextIndex];
    setChatTranslationTone({ chatId: renderingChatId, tone: nextTone });
    setSettingOption({ translationTone: nextTone });
  });

  const handleLanguage = useLastCallback(() => {
    openChatLanguageModal({ chatId: renderingChatId });
  });

  const handleDismiss = useLastCallback(() => {
    requestChatTranslation({ chatId: renderingChatId, toLanguageCode: undefined });
    togglePeerTranslations({ chatId: renderingChatId, isEnabled: false });
  });

  if (!shouldRender) return undefined;

  return (
    <div ref={ref} className={styles.root}>
      <Button
        isText
        size="tiny"
        className={styles.action}
        noForcedUpperCase
        onClick={handleToggle}
      >
        <Icon name="language" className={styles.icon} />
        <span>
          {lang(renderingLanguage ? 'RelayDisableChatAutoTranslation' : 'RelayEnableChatAutoTranslation')}
        </span>
      </Button>
      <div className={styles.controls}>
        {renderingLanguage && (
          <Button
            isText
            size="tiny"
            noForcedUpperCase
            onClick={handleCycleTone}
          >
            {lang(TONE_LABELS[renderingTone])}
          </Button>
        )}
        <Button
          isText
          size="tiny"
          noForcedUpperCase
          onClick={handleLanguage}
        >
          {renderingLanguage || renderingDefaultLanguage}
        </Button>
        <Button
          round
          size="tiny"
          color="translucent"
          ariaLabel={lang('Close')}
          iconName="close"
          onClick={handleDismiss}
        />
      </div>
    </div>
  );
};

export default memo(withGlobal<OwnProps>((global, { chatId }): Complete<StateProps> => ({
  canTranslate: selectCanTranslateChat(global, chatId),
  isPremium: selectIsCurrentUserPremium(global),
  isTranslationDisabled: selectPeerFullInfo(global, chatId)?.isTranslationDisabled,
  translationLanguage: selectRequestedChatTranslationLanguage(global, chatId),
  defaultLanguage: selectChatTranslationLanguagePreference(global, chatId),
  detectedLanguage: selectChat(global, chatId)?.detectedLanguage,
  doNotTranslate: global.settings.byKey.doNotTranslate,
  currentTone: selectRequestedChatTranslationTone(global, chatId),
}))(TranslationPane));
