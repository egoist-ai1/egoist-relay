import type { ElementRef } from '../../../lib/teact/teact';
import { useEffect, useMemo } from '../../../lib/teact/teact';

import type { ChannelFeedMode } from '../../../api/gramjs/methods/channelFeed.types';
import type { ApiSponsoredMessage } from '../../../api/types';

import { callApi } from '../../../api/gramjs/worker/connector';

import useForceUpdate from '../../../hooks/useForceUpdate';
import useLastCallback from '../../../hooks/useLastCallback';

type QueuedAd = { message: ApiSponsoredMessage; postsAfter: number; first: boolean };
export type ChannelNewsAdPlacement = QueuedAd & { afterKey?: string; originalSlot: number };
type Ads = {
  queued: QueuedAd[];
  placed: ChannelNewsAdPlacement[];
  seen: Set<string>;
  last?: ChannelNewsAdPlacement;
  loading?: boolean;
  finished?: boolean;
  started?: boolean;
};

export function findChannelNewsAdSlot(
  postsAfter: number,
  first: boolean,
  hasMore: boolean,
  postBottoms: number[],
  viewportHeight: number,
  last?: { slot: number; bottom: number },
) {
  if (!postBottoms.length || viewportHeight <= 0) return undefined;
  if (first) {
    if (postsAfter <= postBottoms.length) return postsAfter;
    return hasMore ? undefined : postBottoms.length;
  }
  if (!last) return undefined;
  for (let slot = last.slot + Math.max(1, postsAfter); slot < postBottoms.length; slot++) {
    if (postBottoms[slot - 1] - last.bottom >= viewportHeight * 2) return slot;
  }
  return undefined;
}

export function canUseChannelNewsPanel(panel?: HTMLElement): panel is HTMLElement {
  return Boolean(panel?.isConnected && !panel.closest('[hidden], [inert]') && !document.hidden);
}

export function isChannelNewsAdFullyVisible(
  rect: Pick<DOMRect, 'width' | 'height' | 'left' | 'top' | 'right' | 'bottom'>,
  clip: Pick<DOMRect, 'left' | 'top' | 'right' | 'bottom'>,
) {
  return rect.width > 0 && rect.height > 0 && rect.left >= clip.left && rect.top >= clip.top
    && rect.right <= clip.right && rect.bottom <= clip.bottom;
}

type SponsoredOptions = {
  accountId: string;
  mode: ChannelFeedMode;
  scopeKey: object;
  active: boolean;
  panelRef: ElementRef<HTMLDivElement>;
  posts: ReadonlyArray<{ key: string }>;
  hasMore: boolean;
};

export function useChannelNewsSponsored({
  accountId, mode, scopeKey, active, panelRef, posts, hasMore,
}: SponsoredOptions) {
  const { scopes } = useMemo(() => ({ accountId, scopes: new WeakMap<object, Ads>() }), [accountId]);
  let ads = scopes.get(scopeKey);
  if (!ads) {
    ads = { queued: [], placed: [], seen: new Set() };
    scopes.set(scopeKey, ads);
  }
  const scope = ads;
  const forceUpdate = useForceUpdate();

  const request = useLastCallback(() => {
    if (scope.loading || scope.finished) return;
    scope.loading = true;
    void callApi('fetchChannelNewsSponsored', { mode }).then((batch) => {
      if (!batch?.messages.length) {
        scope.finished = true;
        return;
      }
      for (const message of batch.messages) {
        if (scope.seen.has(message.randomId)) continue;
        const first = scope.seen.size === 0;
        scope.seen.add(message.randomId);
        scope.queued.push({ message, postsAfter: first ? batch.firstAfter : batch.postsBetween, first });
      }
      if (!scope.queued.length) scope.finished = true;
    }).catch(() => {
      scope.finished = true;
    }).finally(() => {
      scope.loading = false;
      forceUpdate();
    });
  });

  const process = useLastCallback((scrolledDown = false) => {
    const panel = panelRef.current;
    if (!active || !canUseChannelNewsPanel(panel)) return;
    if (!scope.started) {
      scope.started = true;
      request();
    }
    const entry = scope.queued[0];
    const viewport = panel.getBoundingClientRect();
    if (!entry && !(scrolledDown && scope.last)) return;
    const elements = Array.from(panel.querySelectorAll<HTMLElement>('[data-news-post-key]'));
    const last = scope.last;
    const lastIndex = last?.afterKey ? elements.findIndex((post) => post.dataset.newsPostKey === last.afterKey) : -1;
    const lastSlot = lastIndex >= 0 ? lastIndex + 1 : Math.min(last?.originalSlot ?? 0, elements.length);
    const placed = last && Array.from(panel.querySelectorAll<HTMLElement>('[data-news-sponsored-id]'))
      .find((element) => element.dataset.newsSponsoredId === last.message.randomId);
    const anchor = elements[lastSlot - 1];
    const lastBottom = (placed || anchor)?.getBoundingClientRect().bottom ?? viewport.top;

    if (!entry) {
      const reached = elements[lastSlot];
      if (reached && reached.getBoundingClientRect().top < viewport.bottom) request();
      return;
    }
    const slot = findChannelNewsAdSlot(
      entry.postsAfter, entry.first, hasMore, elements.map((element) => element.getBoundingClientRect().bottom),
      panel.clientHeight, last && { slot: lastSlot, bottom: lastBottom },
    );
    if (slot === undefined) return;
    const placement = { ...entry, afterKey: elements[slot - 1]?.dataset.newsPostKey, originalSlot: slot };
    scope.queued.shift();
    scope.placed.push(placement);
    scope.last = placement;
    forceUpdate();
  });

  useEffect(() => {
    const panel = panelRef.current;
    if (!active || !panel) return undefined;
    let scrollTop = panel.scrollTop;
    const onScroll = () => {
      const down = panel.scrollTop > scrollTop;
      scrollTop = panel.scrollTop;
      process(down);
    };
    const update = () => process();
    const observer = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(update) : undefined;
    observer?.observe(panel);
    if (panel.firstElementChild) observer?.observe(panel.firstElementChild);
    panel.addEventListener('scroll', onScroll, { passive: true });
    document.addEventListener('visibilitychange', update);
    return () => {
      observer?.disconnect();
      panel.removeEventListener('scroll', onScroll);
      document.removeEventListener('visibilitychange', update);
    };
  }, [active, scope, panelRef, process]);

  useEffect(() => {
    process();
  });

  const removePlacement = useMemo(() => (randomId: string) => {
    scope.placed = scope.placed.filter((entry) => entry.message.randomId !== randomId);
    forceUpdate();
  }, [forceUpdate, scope]);

  const byKey = new Map(scope.placed.map((entry) => [entry.afterKey, entry]));
  return {
    leadingPlacement: posts.length ? byKey.get(undefined) : undefined,
    getPlacementAfter: (key: string) => byKey.get(key),
    removePlacement,
  };
}
