import type { BotRow } from "@komo/protocol";
import { keys, updateBot } from "@komo/api";
import * as ContextMenu from "@radix-ui/react-context-menu";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { Icon } from "@/components/icon";
import { openBotPanel } from "@/features/bots/bot-panel-store";
import { errorText } from "@/lib/errors";
import { useNarrow } from "@/lib/hooks";
import { showToast } from "@/lib/toast";
import { m } from "@/paraglide/messages.js";
import { closeDrawer } from "./drawer";

const item = "flex h-8.5 w-full cursor-pointer items-center gap-2.5 rounded-sm px-2.5 text-text outline-none select-none data-highlighted:bg-hover-on-white narrow:h-11 narrow:text-read";

/** 左栏里 bot 的菜单：电脑上右键，手机上长按。`children` 是那一行（一个链接）。 */
export function BotMenu({ bot, children }: { bot: BotRow; children: ReactNode }) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const pin = async (pinned: boolean) => {
    try {
      await updateBot(bot.id, { pinned });
    } catch (error) {
      showToast(m.bots_save_error({ message: errorText(error) }));
    }
    await queryClient.invalidateQueries({ queryKey: keys.bots });
  };
  const narrow = useNarrow();
  const openSettings = () => {
    if (!narrow) return void navigate({ to: "/bots/$id/settings", params: { id: bot.id } });
    openBotPanel();
    closeDrawer();
    void navigate({ to: "/bots/$id", params: { id: bot.id } });
  };
  return (
    <ContextMenu.Root>
      <ContextMenu.Trigger asChild>{children}</ContextMenu.Trigger>
      <ContextMenu.Portal>
        <ContextMenu.Content collisionPadding={8} className="z-30 w-44 rounded-card bg-card p-1.5 shadow-[0_0_0_1px_var(--color-ring-strong),0_8px_24px_rgb(0_0_0/0.12)]">
          {/* 旧 Gateway 记不住置顶，不给这一项 */}
          {bot.pinned !== undefined && (
            <ContextMenu.Item className={item} onSelect={() => void pin(!bot.pinned)}>
              <Icon name={bot.pinned ? "pin-off" : "pin"} />
              {bot.pinned ? m.nav_unpin() : m.nav_pin()}
            </ContextMenu.Item>
          )}
          <ContextMenu.Item className={item} onSelect={openSettings}>
            <Icon name="gear" />
            {m.bot_settings_open()}
          </ContextMenu.Item>
        </ContextMenu.Content>
      </ContextMenu.Portal>
    </ContextMenu.Root>
  );
}
