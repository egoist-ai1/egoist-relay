import { getGlobal } from '../../../global';

import type { ApiChat, ApiMessage } from '../../../api/types';

import { selectActiveRestrictionReasons } from '../../../global/selectors';

export function canReadChannelFeedChat(chat: ApiChat) {
  return !chat.isForbidden && !chat.isRestricted
    && !selectActiveRestrictionReasons(getGlobal(), chat.restrictionReasons).length;
}

export function canReadChannelFeedMessage(message: ApiMessage) {
  return !message.restrictionReasons?.length
    || !selectActiveRestrictionReasons(getGlobal(), message.restrictionReasons).length;
}
