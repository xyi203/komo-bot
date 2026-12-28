import { archiveSession, invalidateSessionLists, isStillRunning, removeSession, restoreSession } from "@komo/api";
import { useQueryClient } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { errorText } from "@/lib/errors";
import { showToast } from "@/lib/toast";
import { m } from "@/paraglide/messages.js";

/*
 * 对话与 worker 共用的归档 / 删除（DESIGN.md「对话与 worker」）：侧栏行的「⋯」与右键菜单、worker 页顶栏的「⋯」都用它。
 * - 归档：逻辑删除，收进 bot 下的「已归档」，能取消归档。还在跑的不能直接归档：菜单里是「停下并归档」，二次确认后先停再归档
 *  （直接归档碰上 409——刚好又跑起来了——也改问这一句）。
 * - 删除：二次确认；在跑的先停下，再逻辑删除，内容不动，之后哪个列表都不列（命令行 `--all` 仍看得到）。网页不给 purge。
 * - 主对话不给这两项（Gateway 也会拒）。
 */

/** 菜单针对的那段会话。 */
export interface SessionTarget {
  id: string;
  title: string;
  /** worker 与对话的文案不同（删除的说明里 worker 多一句命令行）。 */
  worker: boolean;
  archived: boolean;
  /** 在跑：菜单给「停下并归档」而不是「归档」。 */
  running: boolean;
}

type Confirming = "stop" | "delete" | null;

/**
 * 菜单项加确认弹窗：`items` 放进 `DropdownMenuContent`，`dialog` 放在菜单外面（菜单关了弹窗还在）。
 * `onGone` 在归档或删除成功后调（比如正开着这一页就回派它的对话）。
 */
export function useSessionActions(target: SessionTarget, onGone?: () => void): { items: ReactNode; dialog: ReactNode } {
  const queryClient = useQueryClient();
  const [confirming, setConfirming] = useState<Confirming>(null);
  const [busy, setBusy] = useState(false);
  const { id, title } = target;
  // 从菜单项里开弹窗：等菜单收完焦点再开，免得 Radix 两层遮罩抢焦点
  const ask = (what: Confirming) => window.setTimeout(() => setConfirming(what), 0);
  const settle = async () => {
    await invalidateSessionLists(queryClient);
    setConfirming(null);
  };

  const archive = async (stop: boolean) => {
    if (busy) return;
    setBusy(true);
    try {
      await archiveSession(id, stop);
      await settle();
      showToast(m.chat_archived({ title }));
      onGone?.();
    } catch (error) {
      if (!stop && isStillRunning(error)) setConfirming("stop");
      else showToast(m.chat_archive_error({ message: errorText(error) }));
    } finally {
      setBusy(false);
    }
  };
  const remove = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await removeSession(id);
      await settle();
      showToast(m.session_deleted({ title }));
      onGone?.();
    } catch (error) {
      showToast(m.session_delete_error({ message: errorText(error) }));
    } finally {
      setBusy(false);
    }
  };
  const restore = async () => {
    try {
      await restoreSession(id);
      await invalidateSessionLists(queryClient);
      showToast(m.session_unarchived({ title }));
    } catch (error) {
      showToast(m.chat_restore_error({ message: errorText(error) }));
    }
  };

  const items = (
    <>
      {target.archived ? (
        <DropdownMenuItem size="compact" onSelect={() => void restore()}>
          {m.chat_restore()}
        </DropdownMenuItem>
      ) : target.running ? (
        <DropdownMenuItem size="compact" onSelect={() => ask("stop")}>
          {m.session_stop_archive()}
        </DropdownMenuItem>
      ) : (
        <DropdownMenuItem size="compact" onSelect={() => void archive(false)}>
          {m.chat_archive()}
        </DropdownMenuItem>
      )}
      <DropdownMenuItem size="compact" danger onSelect={() => ask("delete")}>
        {m.session_delete()}
      </DropdownMenuItem>
    </>
  );

  const dialog =
    confirming === "stop" ? (
      <ConfirmDialog
        title={m.session_stop_archive_title({ title })}
        body={m.session_stop_archive_body()}
        action={m.session_stop_archive()}
        busy={busy}
        onSure={() => void archive(true)}
        onCancel={() => setConfirming(null)}
      />
    ) : confirming === "delete" ? (
      <ConfirmDialog
        title={m.session_delete_title({ title })}
        body={target.worker ? m.session_delete_worker_body() : m.session_delete_chat_body()}
        action={m.session_delete()}
        danger
        busy={busy}
        onSure={() => void remove()}
        onCancel={() => setConfirming(null)}
      />
    ) : null;

  return { items, dialog };
}

/** 会话页顶栏的「⋯」（worker 与支线对话；主对话不给）：桌面与手机共用顶栏右侧这一格。 */
export function SessionMenu({ target, onGone, onSteps }: { target: SessionTarget; onGone?: () => void; /** 打开这段对话的执行记录；还没有可看的就不给。 */ onSteps?: () => void }) {
  const actions = useSessionActions(target, onGone);
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <IconButton label={m.session_more()} className="narrow:size-11 narrow:bg-float narrow:text-text narrow:shadow-ring-control narrow:after:inset-0">
            <Icon name="more" />
          </IconButton>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" size="compact" onCloseAutoFocus={(event) => event.preventDefault()}>
          {onSteps && (
            <DropdownMenuItem size="compact" onSelect={onSteps}>
              {m.proc_title()}
            </DropdownMenuItem>
          )}
          {actions.items}
        </DropdownMenuContent>
      </DropdownMenu>
      {actions.dialog}
    </>
  );
}

/** 二次确认：标题、一段说明、取消与确定；Esc、点遮罩都是取消。 */
function ConfirmDialog({
  title,
  body,
  action,
  danger = false,
  busy,
  onSure,
  onCancel,
}: {
  title: string;
  body: string;
  action: string;
  danger?: boolean;
  busy: boolean;
  onSure: () => void;
  onCancel: () => void;
}) {
  return (
    <Dialog open onOpenChange={(open) => !open && !busy && onCancel()}>
      <DialogContent className="w-[min(400px,calc(100vw-32px))] p-5" onCloseAutoFocus={(event) => event.preventDefault()}>
        <DialogTitle className="text-body font-semibold break-words">{title}</DialogTitle>
        <DialogDescription className="mt-2 text-label leading-5 text-muted">{body}</DialogDescription>
        <div className="mt-5 flex justify-end gap-2">
          <Button size="sm" disabled={busy} onClick={onCancel}>
            {m.cancel()}
          </Button>
          <Button size="sm" variant={danger ? "danger" : "primary"} disabled={busy} onClick={onSure} autoFocus>
            {action}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
