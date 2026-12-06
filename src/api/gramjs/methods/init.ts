import { setTelegramCdnEndpoint } from '../../../lib/gramjs/extensions/PromisedWebSockets';

import type {
  ApiInitialArgs,
  ApiOnProgress,
  OnApiUpdate,
} from '../../types';
import type { LocalDb } from '../localDb';
import type { MethodArgs, MethodResponse, Methods } from './types';

import Deferred from '../../../util/Deferred';
import { updateFullLocalDb } from '../localDb';
import { init as initUpdateEmitter } from '../updates/apiUpdateEmitter';
import { init as initClient } from './client';
import * as methods from './index';

export function initApi(_onUpdate: OnApiUpdate, initialArgs: ApiInitialArgs, initialLocalDb?: LocalDb) {
  initUpdateEmitter(_onUpdate);
  setTelegramCdnEndpoint(initialArgs.cdnWsEndpoint);

  if (initialLocalDb) updateFullLocalDb(initialLocalDb);

  const connectDeferred = new Deferred<boolean>();
  initClient(initialArgs, () => connectDeferred.resolve(true)).then((result) => {
    if (result === 'apiIdRejected') connectDeferred.resolve(false);
  }, connectDeferred.reject);
  return connectDeferred.promise;
}

export function callApi<T extends keyof Methods>(fnName: T, ...args: MethodArgs<T>): MethodResponse<T> {
  // @ts-ignore
  return methods[fnName](...args) as MethodResponse<T>;
}

export function cancelApiProgress(progressCallback: ApiOnProgress) {
  progressCallback.isCanceled = true;
}
