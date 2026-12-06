import type { ChannelFeedApi } from './channelFeed';

import { callApi } from '../../../api/gramjs';

export const CHANNEL_FEED_API: ChannelFeedApi = {
  forYou: (query, refresh) => callApi('fetchFeedForYou', query, refresh),
  added: (offset) => callApi('fetchFeedAdded', offset),
  readAdded: (position) => callApi('readFeedAdded', position),
};
