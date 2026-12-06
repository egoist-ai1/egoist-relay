import { getGlobal } from '../global';

import type { ChannelFeedMode } from '../api/gramjs/methods/channelFeed.types';

import { ChannelFeed } from '../components/main/feed/channelFeed';
import { CHANNEL_FEED_API } from '../components/main/feed/channelFeedApi';
import { canReadChannelFeedChat, canReadChannelFeedMessage } from '../components/main/feed/channelFeedPermissions';

type TabResult = 'CARDS' | 'EMPTY' | 'ACCESS' | 'LIMIT' | 'ERROR' | 'TIMEOUT';
export type TelegramNewsCheckReason = 'TELEGRAM_NEWS_CHECKING' | `TELEGRAM_NEWS_${TabResult}_${TabResult}`;

const CHECK_TIMEOUT_MS = 30000;
let lastCheck: { accountId: string; reason: TelegramNewsCheckReason } | undefined;

async function checkTab(mode: ChannelFeedMode, accountId: string): Promise<TabResult> {
  const feed = new ChannelFeed(CHANNEL_FEED_API, mode, canReadChannelFeedChat, canReadChannelFeedMessage);
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    const timeout = new Promise<'TIMEOUT'>((resolve) => {
      timer = setTimeout(() => resolve('TIMEOUT'), CHECK_TIMEOUT_MS);
    });
    const load = feed.load(() => getGlobal().currentUserId === accountId && !getGlobal().passcode.isScreenLocked);
    if (await Promise.race([load, timeout]) === 'TIMEOUT') return 'TIMEOUT';
    const { error, posts } = feed.getSnapshot();
    if (error) {
      if (error === 'access') return 'ACCESS';
      if (error === 'rateLimit') return 'LIMIT';
      return 'ERROR';
    }
    return posts.length ? 'CARDS' : 'EMPTY';
  } catch {
    return 'ERROR';
  } finally {
    clearTimeout(timer);
  }
}

export function checkTelegramNews(): Promise<TelegramNewsCheckReason> {
  const { currentUserId, passcode } = getGlobal();
  if (!window.tauri?.checkTelegramNews || !currentUserId || passcode.isScreenLocked) {
    return Promise.resolve('TELEGRAM_NEWS_CHECKING');
  }
  if (lastCheck?.accountId !== currentUserId) {
    const check = { accountId: currentUserId, reason: 'TELEGRAM_NEWS_CHECKING' as TelegramNewsCheckReason };
    lastCheck = check;
    // Только два штатных запроса чтения. Отметка прочтения и показы рекламы выполняются отдельно экраном ленты.
    void Promise.all([checkTab('recommended', currentUserId), checkTab('following', currentUserId)])
      .then(([recommended, following]) => {
        if (getGlobal().currentUserId === check.accountId) check.reason = `TELEGRAM_NEWS_${recommended}_${following}`;
      });
  }
  return Promise.resolve(lastCheck.reason);
}
