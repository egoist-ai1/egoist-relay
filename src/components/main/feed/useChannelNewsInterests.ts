import { useEffect, useRef, useState } from '../../../lib/teact/teact';
import { getGlobal } from '../../../global';

import type { ChannelNewsInterestsData } from '../../../api/gramjs/methods/channelNewsTools';

import { callApi } from '../../../api/gramjs/worker/connector';

import useLastCallback from '../../../hooks/useLastCallback';

type Options = {
  accountId: string;
  isActive: boolean;
  shouldLoad: boolean;
};

type InterestState = {
  accountId: string;
  data?: ChannelNewsInterestsData;
  isLoading?: boolean;
  isSaving?: boolean;
  loadFailed?: boolean;
  saveFailed?: boolean;
};

export type ChannelNewsInterestController = ReturnType<typeof useChannelNewsInterests>;

export default function useChannelNewsInterests({ accountId, isActive, shouldLoad }: Options) {
  const [state, setState] = useState<InterestState>();
  const activeState = state?.accountId === accountId ? state : undefined;
  const operationRef = useRef<{ accountId: string; type: 'load' | 'save' }>();
  const isMountedRef = useRef(true);

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
    };
  }, []);

  const canUseAccount = useLastCallback((currentAccountId: string) => {
    const global = getGlobal();
    return isMountedRef.current && isActive && accountId === currentAccountId
      && global.currentUserId === currentAccountId && !global.passcode?.isScreenLocked;
  });

  const reload = useLastCallback(async () => {
    if (!canUseAccount(accountId) || operationRef.current?.accountId === accountId) return;
    const operation = { accountId, type: 'load' } as const;
    operationRef.current = operation;
    setState({ ...activeState, accountId, isLoading: true, loadFailed: false });
    let data: ChannelNewsInterestsData | undefined;
    try {
      data = await callApi('fetchChannelNewsInterests');
    } catch {
      // Повтор доступен в интерфейсе настроек
    }
    if (operationRef.current !== operation) return;
    operationRef.current = undefined;
    if (!canUseAccount(accountId)) {
      if (isMountedRef.current) setState((current) => current?.accountId === accountId ? undefined : current);
      return;
    }
    setState({
      accountId, data: data || activeState?.data, loadFailed: !data,
    });
  });

  const save = useLastCallback(async (categoryIds: number[]) => {
    if (!canUseAccount(accountId) || operationRef.current?.accountId === accountId || !activeState?.data) return false;
    const operation = { accountId, type: 'save' } as const;
    operationRef.current = operation;
    setState({ ...activeState, isSaving: true, saveFailed: false });
    let saved = false;
    try {
      saved = await callApi('setChannelNewsInterests', { categoryIds });
    } catch {
      // Повтор доступен в интерфейсе настроек
    }
    if (operationRef.current !== operation) return false;
    operationRef.current = undefined;
    if (!canUseAccount(accountId)) {
      if (isMountedRef.current) setState((current) => current?.accountId === accountId ? undefined : current);
      return false;
    }
    setState({
      accountId,
      data: saved ? { ...activeState.data, selected: categoryIds } : activeState.data,
      saveFailed: !saved,
    });
    return saved;
  });

  useEffect(() => {
    if (!shouldLoad || !isActive || activeState) return;
    void reload();
  }, [activeState, isActive, reload, shouldLoad]);

  return {
    data: activeState?.data,
    isLoading: !activeState || activeState.isLoading,
    isSaving: activeState?.isSaving,
    loadFailed: activeState?.loadFailed,
    saveFailed: activeState?.saveFailed,
    reload,
    save,
  };
}
