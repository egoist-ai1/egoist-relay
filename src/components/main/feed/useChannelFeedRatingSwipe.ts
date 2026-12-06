import { useEffect, useRef } from '../../../lib/teact/teact';

import useLastCallback from '../../../hooks/useLastCallback';

const SWIPE_DISTANCE = 72;
const DIRECTION_DISTANCE = 12;
const HORIZONTAL_RATIO = 1.5;
const WHEEL_PAUSE = 180;
const WHEEL_EVENT_COUNT = 2;
const COMPAT_CLICK_DELAY = 400;
const INTERACTIVE = 'a, button:not([data-feed-post]), input, textarea, select, video, audio, [contenteditable]';

type Touch = { id: number; x: number; y: number };
type Wheel = { lastTime: number; distance: number; samples: number; isVertical?: boolean; isComplete?: boolean };

function isHorizontal(x: number, y: number) {
  return Math.abs(x) >= Math.abs(y) * HORIZONTAL_RATIO && x !== 0;
}

function isInteractive(target: EventTarget | null) {
  return target instanceof Element && Boolean(target.closest(INTERACTIVE));
}

export function bindChannelFeedRatingSwipe(row: HTMLElement, rate: (isInteresting: boolean) => void) {
  let touch: Touch | undefined;
  let wheel: Wheel | undefined;
  let swipeTime: number | undefined;

  function handleStart(event: PointerEvent) {
    if (event.pointerType !== 'touch') return;
    touch = event.isPrimary && !event.defaultPrevented && !isInteractive(event.target)
      ? { id: event.pointerId, x: event.clientX, y: event.clientY } : undefined;
  }

  function handleMove(event: PointerEvent) {
    if (touch?.id !== event.pointerId) return;
    const x = event.clientX - touch.x;
    const y = event.clientY - touch.y;
    if (Math.abs(y) >= DIRECTION_DISTANCE && !isHorizontal(x, y)) touch = undefined;
  }

  function handleEnd(event: PointerEvent) {
    if (touch?.id !== event.pointerId) return;
    const x = event.clientX - touch.x;
    const y = event.clientY - touch.y;
    touch = undefined;
    if (Math.abs(x) < SWIPE_DISTANCE || !isHorizontal(x, y)) return;
    swipeTime = event.timeStamp;
    rate(x > 0);
  }

  function handleCancel(event: PointerEvent) {
    if (touch?.id === event.pointerId) touch = undefined;
  }

  function handleClick(event: MouseEvent) {
    if (swipeTime === undefined || event.timeStamp - swipeTime > COMPAT_CLICK_DELAY || !event.detail
      || ('pointerType' in event && event.pointerType !== 'touch')) return;
    swipeTime = undefined;
    event.preventDefault();
    event.stopImmediatePropagation();
  }

  function handleWheel(event: WheelEvent) {
    if (event.defaultPrevented || event.ctrlKey || event.shiftKey || event.metaKey || event.altKey
      || event.deltaMode !== WheelEvent.DOM_DELTA_PIXEL || isInteractive(event.target)) return;

    if (!wheel || event.timeStamp - wheel.lastTime > WHEEL_PAUSE) {
      wheel = { lastTime: event.timeStamp, distance: 0, samples: 0 };
    }
    wheel.lastTime = event.timeStamp;
    const { deltaX, deltaY } = event;
    if (!isHorizontal(deltaX, deltaY)) {
      if (deltaY) wheel.isVertical = true;
      return;
    }
    if (wheel.isVertical) return;
    if (event.cancelable) event.preventDefault();
    if (wheel.isComplete) return;

    if (Math.sign(wheel.distance) !== Math.sign(deltaX)) {
      wheel.distance = 0;
      wheel.samples = 0;
    }
    wheel.distance += deltaX;
    wheel.samples++;
    if (wheel.samples < WHEEL_EVENT_COUNT || Math.abs(wheel.distance) < SWIPE_DISTANCE) return;

    wheel.isComplete = true;
    // Wheel описывает движение области просмотра, тач — движение самой строки.
    rate(wheel.distance < 0);
  }

  row.addEventListener('pointerdown', handleStart, { passive: true });
  row.addEventListener('pointermove', handleMove, { passive: true });
  row.addEventListener('pointerup', handleEnd);
  row.addEventListener('pointercancel', handleCancel);
  row.addEventListener('click', handleClick, true);
  row.addEventListener('wheel', handleWheel, { passive: false });
  return () => {
    row.removeEventListener('pointerdown', handleStart);
    row.removeEventListener('pointermove', handleMove);
    row.removeEventListener('pointerup', handleEnd);
    row.removeEventListener('pointercancel', handleCancel);
    row.removeEventListener('click', handleClick, true);
    row.removeEventListener('wheel', handleWheel);
  };
}

export default function useChannelFeedRatingSwipe(isEnabled: boolean, rate: (isInteresting: boolean) => void) {
  const rowRef = useRef<HTMLElement>();
  const handleRate = useLastCallback(rate);

  useEffect(() => {
    if (isEnabled && rowRef.current) return bindChannelFeedRatingSwipe(rowRef.current, handleRate);
    return undefined;
  }, [isEnabled, handleRate]);

  return rowRef;
}
