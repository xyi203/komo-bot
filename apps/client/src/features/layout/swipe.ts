import { useRef, type TouchEvent } from "react";

/** 横着划多远才算数；同时要比竖着划的明显多。 */
const DISTANCE = 64;

/** 一次划动是往左还是往右；不够远、偏竖的不算。 */
export function swipeOf(dx: number, dy: number): "left" | "right" | null {
  if (Math.abs(dx) < DISTANCE || Math.abs(dx) < Math.abs(dy) * 2) return null;
  return dx > 0 ? "right" : "left";
}

/** 从这里起手的划动归它自己：能横滚的（代码块、表格）和正在打字的框。 */
function ownsSwipe(target: EventTarget | null, edge: EventTarget): boolean {
  for (let el = target as Element | null; el && el !== edge; el = el.parentElement) {
    if (el.matches("input, textarea, select")) return true;
    if (el.scrollWidth > el.clientWidth + 1 && /auto|scroll/.test(getComputedStyle(el).overflowX)) return true;
  }
  return false;
}

/** 左右划：抬手时判断一次，不跟手。 */
export function useSwipe(onSwipe: (direction: "left" | "right") => void) {
  const start = useRef<{ x: number; y: number } | null>(null);
  return {
    onTouchStart: (event: TouchEvent) => {
      const touch = event.touches[0];
      start.current = touch && event.touches.length === 1 && !ownsSwipe(event.target, event.currentTarget) ? { x: touch.clientX, y: touch.clientY } : null;
    },
    onTouchEnd: (event: TouchEvent) => {
      const from = start.current;
      const touch = event.changedTouches[0];
      start.current = null;
      const direction = from && touch ? swipeOf(touch.clientX - from.x, touch.clientY - from.y) : null;
      if (direction) onSwipe(direction);
    },
  };
}
