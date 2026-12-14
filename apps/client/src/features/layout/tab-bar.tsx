import { useBots } from "@komo/api";
import { Link, useRouterState } from "@tanstack/react-router";
import type { ComponentProps, ReactNode } from "react";
import { Icon, type IconName } from "@/components/icon";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { hasBotColumn, isAutomationsPath } from "./paths";

const item =
  "relative flex min-h-14 min-w-0 cursor-pointer flex-col items-center justify-center gap-0.5 text-[11px] leading-4 text-muted no-underline transition-colors active:bg-hover";
const on = "text-text [&_svg]:stroke-[1.9]";

/**
 * 窄屏的底部标签栏（侧栏在手机上的样子，docs/redesign-product.md §7）：对话、定时、设置三个。
 * 角标与侧栏一致：对话上是在等你的条数，设置上是连接 / 配置的提醒点。
 * 底部留出 iOS 的安全区（主屏幕横条）。
 */
export function TabBar() {
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const waiting = useBots().data?.waiting_count ?? 0;
  return (
    <nav aria-label={m.nav_label()} className="grid shrink-0 grid-cols-4 border-t border-border bg-ground pb-[env(safe-area-inset-bottom)]">
      <Tab to="/bots" icon="chat" text={m.sidebar_chats()} label={m.sidebar_chats()} active={hasBotColumn(pathname)} />
      <Tab to="/activity" icon="inbox" text={m.nav_activity()} label={waiting > 0 ? m.activity_waiting({ count: waiting }) : m.nav_activity()} active={pathname.startsWith("/activity")}>
        {waiting > 0 && (
          <span
            aria-hidden="true"
            className="absolute top-1.5 left-1/2 ml-1 h-4 min-w-4 rounded-full bg-wait-dot px-1 text-center text-[10px] leading-4 font-bold text-white tabular-nums shadow-[0_0_0_2px_var(--color-ground)]"
          >
            {waiting}
          </span>
        )}
      </Tab>
      <Tab to="/goals" icon="target" text={m.nav_goals()} label={m.nav_goals()} active={pathname.startsWith("/goals")} />
      <Tab to="/automations" icon="clock" text={m.nav_automations()} label={m.nav_automations()} active={isAutomationsPath(pathname)} />
    </nav>
  );
}

function Tab({
  to,
  icon,
  text,
  label,
  active,
  children,
}: {
  to: ComponentProps<typeof Link>["to"];
  icon: IconName;
  text: string;
  label: string;
  active: boolean;
  children?: ReactNode;
}) {
  return (
    <Link to={to} aria-label={label} aria-current={active ? "page" : undefined} className={cn(item, active && on)}>
      <Icon name={icon} />
      {text}
      {children}
    </Link>
  );
}
