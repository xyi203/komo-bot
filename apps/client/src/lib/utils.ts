import { clsx, type ClassValue } from "clsx";
import { extendTailwindMerge } from "tailwind-merge";

// 自定义字号（styles.css 的 `--text-*`）要报给 tailwind-merge：不报它会当成文字颜色，和 `text-muted` 这类写在一起时丢掉前一个。
// 字号默认还会顶掉写在它前面的 `leading-*`；Tailwind v4 里 `leading-*` 不论先后都盖过字号自带的行高，所以关掉这一条。
const twMerge = extendTailwindMerge({
  override: { conflictingClassGroups: { "font-size": [] } },
  extend: { theme: { text: ["page-title", "dialog-title", "section-title", "read", "body", "label", "small"] } },
});

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}
