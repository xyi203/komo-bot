import { useEffect } from "react";

/**
 * 手机上软键盘弹出时，把可见区域的高度与偏移写进 `--app-height` / `--app-top`：窄屏外壳（app-shell）按它定高，
 * 输入框因此始终在键盘上方。用 visualViewport 而不是 dvh：iOS 的 dvh 不随键盘变，而 visualViewport 在 iOS 与 Android 上都准。
 * 不支持 visualViewport 时变量没设，外壳回落到 `100dvh`。
 *
 * 另外判断键盘是否弹起，弹起时在 <html> 上标 `data-keyboard`（styles.css 据此把 `--safe-bottom` 置 0，`keyboard:` 变体也看它）。
 *
 * 2026-12-15 iPhone Safari（iOS 26，浮动地址栏，非 PWA）键盘弹起后输入框离键盘一大段空白，推断的原因（桌面 Chromium 测不了，
 * 要在 iPhone 上用 ?vvdebug 浮层核对，见 docs/web.md §18）：
 *   1. 输入框底部留的是 `env(safe-area-inset-bottom)`。iOS 键盘弹起后这个值不归零（键盘已经盖住主屏幕横条，
 *      留白纯属多余）；iOS 26 Safari 的浮动地址栏下它可能比 34 还大。键盘弹起时改成不留。
 *   2. 输入框下面还有一整行 Context，键盘弹起时它也垫在输入框和键盘之间（现已收进输入框工具行的小圆环）。
 *   3. iOS 在键盘动画过程中发 visualViewport resize，最后一次可能早于动画结束或地址栏归位，量到的是中间值；
 *      所以 focusin / focusout 之后再隔 100 / 350 / 700ms 各补量一次。
 *   4. 键盘收起后 iOS 偶尔把文档留在滚过的位置（scrollY ≠ 0），外壳是 fixed 的，会整体错位；收起时滚回 0。
 * PWA（standalone）没有地址栏，1–4 一样成立；Android Chrome 有 interactive-widget=resizes-content，布局视口跟着缩，
 * safe-area 底边在键盘弹起时本来就是 0，这里的判定只会把一个本来就 0 的值再置 0。
 */

/** 可见高度比基准少这么多（px）且焦点在可输入的元素上，才算软键盘弹起；挡住地址栏伸缩（≈50）之类的抖动。 */
export const KEYBOARD_MIN = 120;

export interface ViewportBaseline {
  width: number;
  height: number;
}

/**
 * 没有键盘时的可见高度：同一宽度下见过的最大 visualViewport.height 与 innerHeight 取大。
 * iOS 的 innerHeight 不随键盘变（直接就是基准）；Android 的 resizes-content 下 innerHeight 也跟着缩，只能靠"见过的最大值"。
 * 宽度变了（转屏）就重来。
 */
export function nextBaseline(previous: ViewportBaseline | null, sample: { width: number; height: number; innerHeight: number }): ViewportBaseline {
  const floor = Math.max(sample.height, sample.innerHeight);
  if (!previous || Math.abs(previous.width - sample.width) > 1) return { width: sample.width, height: floor };
  return { width: previous.width, height: Math.max(previous.height, floor) };
}

/** 软键盘是否弹起：焦点在输入框里，且可见高度比基准少了至少 KEYBOARD_MIN。 */
export function keyboardOpen(baseline: number, height: number, editing: boolean): boolean {
  return editing && baseline - height >= KEYBOARD_MIN;
}

/** 当前焦点是不是会弹软键盘的元素。 */
export function isEditable(el: Element | null): boolean {
  if (!el) return false;
  if (el instanceof HTMLTextAreaElement) return !el.readOnly && !el.disabled;
  if (el instanceof HTMLInputElement) return !el.readOnly && !el.disabled && !NON_TEXT.has(el.type);
  return el instanceof HTMLElement && el.isContentEditable;
}

const NON_TEXT = new Set(["button", "checkbox", "radio", "range", "color", "file", "submit", "reset", "image", "hidden"]);

/** 最近一次量到的东西，给 ?vvdebug 浮层看。 */
export const viewportState = { baseline: 0, keyboard: false };

export function useViewportVars(active: boolean) {
  useEffect(() => {
    const viewport = window.visualViewport;
    if (!active || !viewport) return;
    const root = document.documentElement;
    let baseline: ViewportBaseline | null = null;
    let frame = 0;
    const timers: number[] = [];
    const apply = () => {
      frame = 0;
      baseline = nextBaseline(baseline, { width: viewport.width, height: viewport.height, innerHeight: window.innerHeight });
      const open = keyboardOpen(baseline.height, viewport.height, isEditable(document.activeElement));
      const was = root.dataset.keyboard === "open";
      root.style.setProperty("--app-height", `${viewport.height}px`);
      root.style.setProperty("--app-top", `${viewport.offsetTop}px`);
      if (open) root.dataset.keyboard = "open";
      else delete root.dataset.keyboard;
      // 键盘收起后 iOS 有时把文档留在滚过的位置，fixed 的外壳会跟着错位（原因 4）
      if (was && !open && window.scrollY !== 0) window.scrollTo(0, 0);
      viewportState.baseline = baseline.height;
      viewportState.keyboard = open;
    };
    const schedule = () => {
      if (!frame) frame = requestAnimationFrame(apply);
    };
    // 键盘动画期间的最后一次 resize 可能是中间值（原因 3）：焦点进出后再补量几次
    const settle = () => {
      schedule();
      for (const ms of [100, 350, 700]) timers.push(window.setTimeout(schedule, ms));
    };
    apply();
    viewport.addEventListener("resize", schedule);
    viewport.addEventListener("scroll", schedule);
    window.addEventListener("resize", schedule);
    document.addEventListener("focusin", settle);
    document.addEventListener("focusout", settle);
    return () => {
      viewport.removeEventListener("resize", schedule);
      viewport.removeEventListener("scroll", schedule);
      window.removeEventListener("resize", schedule);
      document.removeEventListener("focusin", settle);
      document.removeEventListener("focusout", settle);
      cancelAnimationFrame(frame);
      for (const id of timers) clearTimeout(id);
      root.style.removeProperty("--app-height");
      root.style.removeProperty("--app-top");
      delete root.dataset.keyboard;
    };
  }, [active]);
}
