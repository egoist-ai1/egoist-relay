import type { ApiLanguage } from '../../api/types';
import type {
  AnimationLevel, FoldersPosition, IThemeSettings, PerformanceType, Point, Size, ThemeKey, TimeFormat,
} from '../../types';

export interface SharedState {
  cacheVersion: number;
  settings: SharedSettings;
  isInitial?: true;
}

export interface SharedSettings {
  shouldUseSystemTheme: boolean;
  theme: ThemeKey;
  themes: Partial<Record<ThemeKey, IThemeSettings>>;
  language: string;
  languages?: ApiLanguage[];
  performance: PerformanceType;
  messageTextSize: number;
  instantViewFontSizeAdjust: number;
  animationLevel: AnimationLevel;
  foldersPosition: FoldersPosition;
  // This can be deleted after September 2025, along with the corresponding migration
  wasAnimationLevelSetManually?: boolean;
  messageSendKeyCombo: 'enter' | 'ctrl-enter';
  shouldReplaceTextShortcuts: boolean;
  browserCachedPosition?: Point;
  browserCachedSize?: Size;
  timeFormat: TimeFormat;
  wasTimeFormatSetManually: boolean;
  isConnectionStatusMinimized: boolean;
  canDisplayChatInTitle: boolean;
  shouldForceHttpTransport?: boolean;
  shouldAllowHttpTransport?: boolean;
  shouldCollectDebugLogs?: boolean;
  shouldDebugExportedSenders?: boolean;
  shouldWarnAboutFiles?: boolean;
  // Прогрев X и Instagram после готовности Telegram; по умолчанию включён
  shouldWarmupVisibleSocialViews?: boolean;
  // Скрытые в rail сервисы не создаются и не прогреваются; по умолчанию показаны
  shouldHideX?: boolean;
  shouldHideInstagram?: boolean;
  // Уведомления X и Instagram в Windows; по умолчанию включены с фильтром подписок в X
  shouldDisableXNotifications?: boolean;
  shouldNotifyXFollowingOnly?: boolean;
  shouldDisableInstagramNotifications?: boolean;
  shouldKeepDeletedMessages: boolean;
  deletedMessagesRetentionDays: number;
  deletedMessagesMaxMegabytes: number;
  shouldSkipBrowserCloseConfirmation: boolean;
}
