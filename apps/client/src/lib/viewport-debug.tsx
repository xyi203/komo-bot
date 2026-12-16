import { useEffect, useState } from "react";
import { viewportState } from "./viewport";

// ?vvdebug 浮层（docs/web.md §18）：地址带 `?vvdebug` 打开一次后，本标签页里一直显示（记在 sessionStorage），`?vvdebug=0` 关掉。
// 用来在 iPhone 上截图定位键盘与可见区域的问题：打印 innerHeight、visualViewport 的高度与偏移、外壳与输入框的位置、
// safe-area 底边等。不进文案表：只给开发者看，固定英文缩写。

const KEY = "komo.vvdebug";

function enabled(): boolean {
  try {
    const param = new URLSearchParams(window.location.search).get("vvdebug");
    if (param === "0") sessionStorage.removeItem(KEY);
    else if (param !== null) sessionStorage.setItem(KEY, "1");
    return sessionStorage.getItem(KEY) === "1";
  } catch {
    return false;
  }
}

function safeBottom(): number {
  const probe = document.createElement("div");
  probe.style.cssText = "position:fixed;visibility:hidden;padding-bottom:env(safe-area-inset-bottom)";
  document.body.appendChild(probe);
  const value = parseFloat(getComputedStyle(probe).paddingBottom) || 0;
  probe.remove();
  return value;
}

function sample(): string[] {
  const vv = window.visualViewport;
  const root = document.documentElement;
  const shell = document.querySelector("[data-app-shell]")?.getBoundingClientRect();
  const form = document.querySelector("[data-composer]")?.getBoundingClientRect();
  const r = (n: number | undefined) => (n === undefined ? "-" : Math.round(n * 10) / 10);
  return [
    `inner ${window.innerWidth}×${window.innerHeight}  outer ${window.outerHeight}  client ${root.clientHeight}`,
    `vv h ${r(vv?.height)}  top ${r(vv?.offsetTop)}  pageTop ${r(vv?.pageTop)}  scale ${r(vv?.scale)}`,
    `scrollY ${r(window.scrollY)}  screen ${screen.height}  dpr ${window.devicePixelRatio}`,
    `--app-h ${root.style.getPropertyValue("--app-height") || "-"}  --app-top ${root.style.getPropertyValue("--app-top") || "-"}`,
    `shell top ${r(shell?.top)} h ${r(shell?.height)} bottom ${r(shell?.bottom)}`,
    `composer bottom ${r(form?.bottom)}  gap-to-vv ${form && vv ? r(vv.height - form.bottom) : "-"}`,
    `safe-bottom ${safeBottom()}  base ${r(viewportState.baseline)}  kb ${viewportState.keyboard ? "open" : "closed"}`,
    `standalone ${matchMedia("(display-mode: standalone)").matches || (navigator as { standalone?: boolean }).standalone === true}`,
  ];
}

/** 只在 ?vvdebug 打开时挂上；每 300ms 与 visualViewport 变化时刷新。 */
export function ViewportDebug() {
  const [on] = useState(() => typeof window !== "undefined" && enabled());
  const [lines, setLines] = useState<string[]>([]);
  useEffect(() => {
    if (!on) return;
    const tick = () => setLines(sample());
    tick();
    const id = window.setInterval(tick, 300);
    window.visualViewport?.addEventListener("resize", tick);
    window.visualViewport?.addEventListener("scroll", tick);
    return () => {
      clearInterval(id);
      window.visualViewport?.removeEventListener("resize", tick);
      window.visualViewport?.removeEventListener("scroll", tick);
    };
  }, [on]);
  if (!on) return null;
  return (
    <pre
      aria-hidden="true"
      className="pointer-events-none fixed top-[calc(var(--app-top,0px)+60px)] left-2 z-[100] m-0 rounded-inner bg-black/75 px-2 py-1.5 font-mono text-[10px] leading-[14px] whitespace-pre text-white"
    >
      {lines.join("\n")}
    </pre>
  );
}
