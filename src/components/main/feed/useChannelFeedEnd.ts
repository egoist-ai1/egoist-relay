import { type ElementRef, useEffect } from '../../../lib/teact/teact';

import { requestMeasure } from '../../../lib/fasterdom/fasterdom';

const PREFETCH_DISTANCE = 480;

export default function useChannelFeedEnd(
  rootRef: ElementRef<HTMLDivElement>,
  canLoad: boolean,
  shouldLoadFirstPage: boolean,
  revision: number,
  visibleCount: number,
  onEnd: (root: HTMLDivElement) => boolean,
) {
  useEffect(() => {
    const root = rootRef.current;
    const end = root?.querySelector('[data-feed-end]');
    if (!canLoad || !root || !end) return undefined;

    let isDisposed = false;
    let isScheduled = false;
    let hasRequested = false;
    const check = () => {
      if (isScheduled || hasRequested) return;
      isScheduled = true;
      requestMeasure(() => {
        isScheduled = false;
        if (isDisposed || document.hidden || root.hidden || root.closest('[inert]')) return;
        const { clientHeight, scrollHeight, scrollTop } = root;
        if (shouldLoadFirstPage || (clientHeight > 0 && scrollHeight - scrollTop - clientHeight <= PREFETCH_DISTANCE)) {
          hasRequested = onEnd(root);
        }
      });
    };

    const intersectionObserver = typeof IntersectionObserver === 'function'
      ? new IntersectionObserver(check, { root, rootMargin: `0px 0px ${PREFETCH_DISTANCE}px` }) : undefined;
    intersectionObserver?.observe(end);
    const resizeObserver = typeof ResizeObserver === 'function' ? new ResizeObserver(check) : undefined;
    resizeObserver?.observe(root);
    resizeObserver?.observe(end.parentElement!);
    const inertObserver = new MutationObserver(check);
    for (let ancestor = root.parentElement; ancestor; ancestor = ancestor.parentElement) {
      inertObserver.observe(ancestor, { attributeFilter: ['inert'] });
    }
    root.addEventListener('scroll', check, { passive: true });
    window.addEventListener('resize', check);
    document.addEventListener('visibilitychange', check);
    // Точка конца может остаться в зоне подгрузки после обновления страницы
    check();

    return () => {
      isDisposed = true;
      intersectionObserver?.disconnect();
      resizeObserver?.disconnect();
      inertObserver.disconnect();
      root.removeEventListener('scroll', check);
      window.removeEventListener('resize', check);
      document.removeEventListener('visibilitychange', check);
    };
  }, [rootRef, canLoad, shouldLoadFirstPage, revision, visibleCount, onEnd]);
}
