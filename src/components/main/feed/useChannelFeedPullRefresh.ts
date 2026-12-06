import { type ElementRef, useEffect } from '../../../lib/teact/teact';

import { requestMutation } from '../../../lib/fasterdom/fasterdom';

const SCROLL_TOP_TOLERANCE = 1;
const ANGLE_RATIO = 1.35;
const START_DISTANCE = 10;
const REFRESH_DISTANCE = 72;
const MAX_INDICATOR_SHIFT = 22;
const INTERACTIVE = 'a, button, input, textarea, select, summary, video, audio, [contenteditable], [role="button"]';

type Pull = { id: number; x: number; y: number; isCaptured: boolean };

function isPanelActive(root: HTMLElement) {
  return root.isConnected && !root.closest('[hidden], [inert]') && !document.hidden;
}

export function bindChannelFeedPullRefresh(
  root: HTMLElement, indicator: HTMLElement, canStart: () => boolean, onRefresh: NoneToVoidFunction,
) {
  let pull: Pull | undefined;
  let isDisposed = false;
  let isScheduled = false;
  let phase: 'pulling' | 'armed' | undefined;
  let shift = 0;
  let canPullFromTop = false;

  function updateIndicator() {
    if (isScheduled) return;
    isScheduled = true;
    requestMutation(() => {
      isScheduled = false;
      if (isDisposed) return;
      root.toggleAttribute('data-feed-pull-top', canPullFromTop);
      if (phase) indicator.dataset.phase = phase;
      else delete indicator.dataset.phase;
      indicator.style.setProperty('--pull-shift', `${shift}px`);
    });
  }

  function cancel() {
    const current = pull;
    pull = undefined;
    phase = undefined;
    shift = 0;
    if (current && root.hasPointerCapture?.(current.id)) root.releasePointerCapture(current.id);
    updateIndicator();
  }

  function canPull() {
    return canStart() && isPanelActive(root) && root.scrollTop <= SCROLL_TOP_TOLERANCE;
  }

  function updateTop() {
    const next = canPull();
    if (canPullFromTop === next) return;
    canPullFromTop = next;
    if (!next && pull) cancel();
    updateIndicator();
  }

  function handleDown(event: PointerEvent) {
    if (event.defaultPrevented || !event.isPrimary || event.button !== 0
      || event.ctrlKey || event.altKey || event.shiftKey || event.metaKey || !canPull()) return;
    const target = event.target;
    if (!(target instanceof Element) || target.closest(INTERACTIVE)) return;
    // Мышью тянем за свободное место. Текст карточки остаётся доступен для выделения.
    if (event.pointerType === 'mouse' && target.closest('article, p, label, [role="status"]')) return;
    pull = {
      id: event.pointerId, x: event.clientX, y: event.clientY, isCaptured: false,
    };
  }

  function handleMove(event: PointerEvent) {
    if (pull?.id !== event.pointerId) return;
    const dx = Math.abs(event.clientX - pull.x);
    const dy = event.clientY - pull.y;
    const selection = window.getSelection();
    if (!canPull() || (selection?.anchorNode && !selection.isCollapsed && root.contains(selection.anchorNode))) {
      cancel();
      return;
    }
    if (!pull.isCaptured) {
      if (Math.max(dx, Math.abs(dy)) < START_DISTANCE) return;
      if (dy < dx * ANGLE_RATIO) {
        cancel();
        return;
      }
      pull.isCaptured = true;
      root.setPointerCapture?.(event.pointerId);
    }
    phase = dy >= Math.max(REFRESH_DISTANCE, dx * ANGLE_RATIO) ? 'armed' : 'pulling';
    shift = Math.min(MAX_INDICATOR_SHIFT, Math.max(0, dy - START_DISTANCE) / 3);
    updateIndicator();
  }

  function handleUp(event: PointerEvent) {
    if (pull?.id !== event.pointerId) return;
    const dx = Math.abs(event.clientX - pull.x);
    const dy = event.clientY - pull.y;
    const shouldRefresh = pull.isCaptured && dy >= Math.max(REFRESH_DISTANCE, dx * ANGLE_RATIO) && canPull();
    cancel();
    if (shouldRefresh) onRefresh();
  }

  function handlePointerLost(event: PointerEvent) {
    if (pull?.id === event.pointerId) cancel();
  }

  function handleCaptureLost(event: PointerEvent) {
    // Сенсор сначала захватывает дочерний элемент. Передача контейнеру — часть жеста.
    if (event.target === root || !pull?.isCaptured) handlePointerLost(event);
  }

  function handleLeave(event: PointerEvent) {
    if (!pull?.isCaptured) handlePointerLost(event);
  }

  function handleOtherPointer(event: PointerEvent) {
    if (pull && pull.id !== event.pointerId) cancel();
  }

  let focusObserver: MutationObserver | undefined;
  if (typeof MutationObserver === 'function') {
    focusObserver = new MutationObserver(() => {
      if (!isPanelActive(root)) cancel();
      updateTop();
    });
    for (let node: HTMLElement | null = root; node; node = node.parentElement) {
      focusObserver.observe(node, { attributeFilter: ['hidden', 'inert'] });
    }
  }

  root.addEventListener('scroll', updateTop, { passive: true });
  root.addEventListener('pointerdown', handleDown, { passive: true });
  root.addEventListener('pointermove', handleMove, { passive: true });
  root.addEventListener('pointerup', handleUp);
  root.addEventListener('pointercancel', handlePointerLost);
  root.addEventListener('lostpointercapture', handleCaptureLost);
  root.addEventListener('pointerleave', handleLeave);
  root.addEventListener('contextmenu', cancel);
  window.addEventListener('pointerdown', handleOtherPointer, true);
  window.addEventListener('blur', cancel);
  document.addEventListener('visibilitychange', updateTop);
  updateTop();

  return () => {
    isDisposed = true;
    cancel();
    root.removeAttribute('data-feed-pull-top');
    delete indicator.dataset.phase;
    indicator.style.removeProperty('--pull-shift');
    focusObserver?.disconnect();
    root.removeEventListener('scroll', updateTop);
    root.removeEventListener('pointerdown', handleDown);
    root.removeEventListener('pointermove', handleMove);
    root.removeEventListener('pointerup', handleUp);
    root.removeEventListener('pointercancel', handlePointerLost);
    root.removeEventListener('lostpointercapture', handleCaptureLost);
    root.removeEventListener('pointerleave', handleLeave);
    root.removeEventListener('contextmenu', cancel);
    window.removeEventListener('pointerdown', handleOtherPointer, true);
    window.removeEventListener('blur', cancel);
    document.removeEventListener('visibilitychange', updateTop);
  };
}

export default function useChannelFeedPullRefresh(
  rootRef: ElementRef<HTMLDivElement>,
  indicatorRef: ElementRef<HTMLSpanElement>,
  isEnabled: boolean,
  scope: object | undefined,
  canStart: () => boolean,
  onRefresh: NoneToVoidFunction,
) {
  useEffect(() => {
    const root = rootRef.current;
    const indicator = indicatorRef.current;
    if (!root || !indicator || !isEnabled) return undefined;
    return bindChannelFeedPullRefresh(root, indicator, canStart, onRefresh);
  }, [rootRef, indicatorRef, isEnabled, scope, canStart, onRefresh]);
}
