import type { FC } from '../../lib/teact/teact';
import { memo } from '../../lib/teact/teact';
import { getActions, withGlobal } from '../../global';

import type { TranslationTone } from '../../types';
import { TRANSLATION_TONES } from '../../types';

import {
  selectCanTranslateChat,
  selectChat,
  selectChatTranslationLanguagePreference,
  selectLanguageCode,
  selectRequestedChatTranslationLanguage,
  selectRequestedChatTranslationTone,
} from '../../global/selectors';

import useLang from '../../hooks/useLang';
import useLastCallback from '../../hooks/useLastCallback';
import useOldLang from '../../hooks/useOldLang';

import Icon from '../common/icons/Icon';
import MenuItem from '../ui/MenuItem';
import NestedMenuItem from '../ui/NestedMenuItem';

type OwnProps = { chatId: string; onClose: NoneToVoidFunction };

type StateProps = {
  canTranslate: boolean;
  translationLanguage?: string;
  defaultLanguage: string;
  language: string;
  detectedLanguage?: string;
  doNotTranslate: string[];
  currentTone: TranslationTone;
};

const TONE_LABELS = {
  neutral: 'TranslationToneNeutral',
  formal: 'TranslationToneFormal',
  casual: 'TranslationToneCasual',
} as const;

const ChatTranslationMenuItems: FC<OwnProps & StateProps> = ({
  chatId, canTranslate, translationLanguage, defaultLanguage, language, detectedLanguage, doNotTranslate, currentTone,
  onClose,
}) => {
  const {
    openChatLanguageModal, requestChatTranslation, setChatTranslationTone, setSettingOption, showNotification,
  } = getActions();
  const lang = useLang();
  const oldLang = useOldLang();

  const getTextWithLanguage = useLastCallback((key: string, langCode: string) => {
    const simplified = langCode.split('-')[0];
    const languageKey = `TranslateLanguage${simplified.toUpperCase()}`;
    const translatedName = oldLang(languageKey);
    if (translatedName !== languageKey) return oldLang(key, translatedName);

    const name = new Intl.DisplayNames([language], { type: 'language' }).of(langCode)!;
    return oldLang(`${key}Other`, name);
  });

  const handleToggle = useLastCallback(() => {
    requestChatTranslation({ chatId, toLanguageCode: translationLanguage ? undefined : defaultLanguage });
    onClose();
  });

  const handleChangeLanguage = useLastCallback(() => {
    onClose();
    openChatLanguageModal({ chatId });
  });

  const handleSetTone = useLastCallback((tone: TranslationTone) => {
    setChatTranslationTone({ chatId, tone });
    setSettingOption({ translationTone: tone });
    onClose();
  });

  const handleDoNotTranslate = useLastCallback(() => {
    if (!detectedLanguage) return;
    setSettingOption({ doNotTranslate: [...doNotTranslate, detectedLanguage] });
    requestChatTranslation({ chatId, toLanguageCode: undefined });
    showNotification({ message: getTextWithLanguage('AddedToDoNotTranslate', detectedLanguage) });
    onClose();
  });

  if (!canTranslate) return undefined;

  const canExcludeLanguage = detectedLanguage && !doNotTranslate.includes(detectedLanguage);
  const toggleText = lang(translationLanguage ? 'RelayDisableChatAutoTranslation' : 'RelayEnableChatAutoTranslation');

  return (
    <>
      <MenuItem className="chat-translation-toggle" icon="language" onClick={handleToggle}>
        {toggleText}
      </MenuItem>
      <MenuItem className="chat-translation-language" icon="replace" onClick={handleChangeLanguage}>
        {oldLang('Chat.Translate.Menu.To')}
      </MenuItem>
      {translationLanguage && (
        <NestedMenuItem
          icon="tone"
          submenuClassName="translation-tone-menu"
          submenu={TRANSLATION_TONES.map((tone) => (
            <MenuItem
              key={tone}
              icon={currentTone === tone ? 'message-succeeded' : undefined}
              customIcon={currentTone !== tone ? <Icon name="placeholder" /> : undefined}
              onClick={() => handleSetTone(tone)}
            >
              {lang(TONE_LABELS[tone])}
            </MenuItem>
          ))}
        >
          {lang('TranslationTone')}
        </NestedMenuItem>
      )}
      {translationLanguage && canExcludeLanguage && (
        <MenuItem icon="hand-stop" onClick={handleDoNotTranslate}>
          {getTextWithLanguage('DoNotTranslateLanguage', detectedLanguage)}
        </MenuItem>
      )}
    </>
  );
};

export default memo(withGlobal<OwnProps>((global, { chatId }): Complete<StateProps> => ({
  canTranslate: selectCanTranslateChat(global, chatId),
  translationLanguage: selectRequestedChatTranslationLanguage(global, chatId),
  defaultLanguage: selectChatTranslationLanguagePreference(global, chatId),
  language: selectLanguageCode(global),
  detectedLanguage: selectChat(global, chatId)?.detectedLanguage,
  doNotTranslate: global.settings.byKey.doNotTranslate,
  currentTone: selectRequestedChatTranslationTone(global, chatId),
}))(ChatTranslationMenuItems));
