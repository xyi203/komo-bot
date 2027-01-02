/** 轻震一下。iPhone 的网页自己不能震，靠 App 壳里的 `komoHaptic`（`WebController.swift`）；在 Safari 里打开就不震。 */
export function haptic() {
  const shell = (window as { webkit?: { messageHandlers?: { komoHaptic?: { postMessage(body: null): void } } } }).webkit?.messageHandlers?.komoHaptic;
  if (shell) shell.postMessage(null);
  else navigator.vibrate?.(12);
}
