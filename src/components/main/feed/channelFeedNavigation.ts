import { createContext } from '../../../lib/teact/teact';

export const CHANNEL_FEED_ENTRY_ID = 'telegram-feed-entry';
export const CHANNEL_FEED_HEADER_ID = 'telegram-news-button';
export const CHANNEL_FEED_REGION_ID = 'telegram-feed';
export const CHANNEL_FEED_RETURN_ID = 'telegram-feed-return';

export const ChannelFeedEntryContext = createContext<NoneToVoidFunction | undefined>();
