import { Link } from "@tanstack/react-router";
import { useEffect, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

/** 整页的外框与页头（动态、定时共用）。页头和列表一样最宽 760，按钮才和列表右缘对齐；`wide` 是看板，铺满。窄屏左边有返回（回首页）。 */
export function Page({
  title,
  finding,
  actions,
  bare,
  wide,
  children,
}: {
  title: string;
  finding?: ReactNode;
  actions?: ReactNode;
  /** 不画页头（窄屏详情盖住整页时）。 */
  bare?: boolean;
  wide?: boolean;
  children: ReactNode;
}) {
  useEffect(() => {
    document.title = title + " · " + m.app_name();
  }, [title]);
  return (
    <section aria-label={title} className="px-8 pt-7 pb-10 max-[600px]:px-4 max-[600px]:pt-4 narrow:pt-[max(1rem,env(safe-area-inset-top))] narrow:pb-[calc(2rem+var(--safe-bottom))]">
      <header hidden={bare} className={cn("mb-6 grid grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3", !wide && "mx-auto max-w-190")}>
        <HomeLink />
        <div className="col-start-2 min-w-0">
          <h1 className="text-page-title font-semibold tracking-tight">{title}</h1>
          {finding && <p className="mt-0.5 text-read text-muted">{finding}</p>}
        </div>
        {actions}
      </header>
      {children}
    </section>
  );
}

/** 窄屏页头左边的返回：回默认 bot 的对话。宽屏侧栏常在，不画。 */
export function HomeLink() {
  return (
    <Link to="/" aria-label={m.nav_back_home()} title={m.nav_back_home()} className="hidden size-11 place-items-center rounded-full bg-float text-text no-underline shadow-ring-control narrow:grid">
      <Icon name="left" className="size-5" />
    </Link>
  );
}

/** 虚线框：空与没有选中时的说明。 */
export function EmptyFrame({ children, className }: { children: ReactNode; className?: string }) {
  return <p className={cn("my-3 rounded-[14px] bg-raised px-4 py-3 text-label text-muted", className)}>{children}</p>;
}

/** 加载：最终布局里放平的灰条，不做微光。 */
export function SkeletonRows({ count = 5, className }: { count?: number; className?: string }) {
  return (
    <div aria-hidden="true">
      {Array.from({ length: count }, (_, i) => (
        <div key={i} className={cn("flex h-14 items-center border-b border-rule", className)}>
          <span className="block h-3 rounded-xs bg-active" style={{ width: `${[72, 56, 64, 48, 60][i % 5]}%` }} />
        </div>
      ))}
    </div>
  );
}

/** 出错留在出问题的那一块：一句原因与重试。 */
export function BlockError({ message, onRetry }: { message: string; onRetry: () => void }) {
  return (
    <div className="m-2 rounded-[14px] bg-raised px-4 py-3 text-label text-muted">
      <p className="mb-1.5">{message}</p>
      <button type="button" onClick={onRetry} className="cursor-pointer font-medium text-text underline underline-offset-3">
        {m.retry()}
      </button>
    </div>
  );
}
