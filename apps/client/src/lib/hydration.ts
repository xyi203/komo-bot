// 首屏由服务端画好时，网页接手的第一遍要画出一模一样的，可服务端不知道这台浏览器里存过的偏好和草稿。
// 所以第一遍读到存过的一律先当没有，记下来；接手完、上屏之前再按真的重画一遍（i18n.tsx 的 `LocaleProvider`）。

let hydrating = false;
let missed = false;

export function beginHydration(rendered: boolean): void {
  hydrating = rendered;
}

/** 读到一个存过的值时问一下：现在得当它不存在吗。 */
export function hideStored(): boolean {
  if (hydrating) missed = true;
  return hydrating;
}

export const isHydrating = () => hydrating;

/** 接手完了；返回要不要重画。 */
export function endHydration(): boolean {
  hydrating = false;
  return missed;
}
