import type { BotDetail } from "@komo/protocol";
import { useState, type ComponentProps, type ReactNode } from "react";
import { Icon, type IconName } from "@/components/icon";
import { DialogClose, DialogTitle } from "@/components/ui/dialog";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { ABOUT_MAX, BotAbout } from "./bot-about";
import { useSaveBot } from "./use-save-bot";

// 电脑上资料页和设置页的样子，尺寸照 Grok Bot 的 Mac 端量的。手机不用这里的东西。

/** 两个胶囊标签。 */
export function DeskTabs<T extends string>({ label, value, tabs, onChange, className }: { label: string; value: T; tabs: readonly { id: T; label: string }[]; onChange: (id: T) => void; className?: string }) {
  return (
    <div role="group" aria-label={label} className={cn("flex gap-1", className)}>
      {tabs.map((tab) => (
        <button
          key={tab.id}
          type="button"
          aria-pressed={value === tab.id}
          onClick={() => onChange(tab.id)}
          className="h-7 cursor-pointer rounded-full px-3 text-body text-muted transition-colors hover:text-text aria-pressed:bg-active aria-pressed:text-text"
        >
          {tab.label}
        </button>
      ))}
    </div>
  );
}

/** 一节：灰色小标题，右边可带一个小动作，下面一张卡，一行一项。 */
export function DeskGroup({ title, action, children }: { title?: ReactNode; action?: ReactNode; children: ReactNode }) {
  return (
    <section className="mt-7 first:mt-0">
      {title && (
        <div className="mb-2 flex items-baseline gap-3 px-3.5 text-label text-muted">
          <h2 className="m-0 min-w-0 flex-1 text-label font-normal">{title}</h2>
          {action}
        </div>
      )}
      <div className="rounded-card bg-card px-3.5 shadow-ring">{children}</div>
    </section>
  );
}

/** 节标题右边的小动作。 */
export function DeskAction(props: ComponentProps<"button">) {
  return <button type="button" className="cursor-pointer text-label text-muted hover:text-text" {...props} />;
}

const rowBox = "flex min-h-13 items-center gap-3 border-b border-rule py-2 last:border-b-0";

/** 卡里的一行：图标、名字和一句小字，右边控件。 */
export function DeskRow({ icon, title, desc, children, className }: { icon?: ReactNode; title: ReactNode; desc?: ReactNode; children?: ReactNode; className?: string }) {
  return (
    <div className={cn(rowBox, className)}>
      {icon}
      <div className="min-w-0 flex-1">
        <div className="text-body [overflow-wrap:anywhere]">{title}</div>
        {desc && <div className="text-label leading-4.5 text-muted">{desc}</div>}
      </div>
      {children}
    </div>
  );
}

/** 行左边带框的图标。 */
export function DeskIcon({ name }: { name: IconName }) {
  return (
    <span aria-hidden="true" className="grid size-7 shrink-0 place-items-center rounded-control bg-card text-muted shadow-ring">
      <Icon name={name} className="size-4" />
    </span>
  );
}

/** 简介：点一下就能写，写着的时候右下角有字数。资料页和设置页是同一份。 */
export function AboutGroup({ id, title, icon }: { id: string; title: string; icon?: IconName }) {
  const [draft, setDraft] = useState<string>();
  return (
    <section className="mt-7 first:mt-0">
      <label htmlFor="bot-about" className="mb-2 block px-3.5 text-label text-muted">
        {title}
      </label>
      <div className="rounded-card bg-card px-3.5 py-2.5 shadow-ring focus-within:shadow-[0_0_0_1px_var(--color-ring-strong)]">
        <div className={cn("flex gap-3", icon && "min-h-8 items-center")}>
          {icon && <DeskIcon name={icon} />}
          <BotAbout id={id} inputId="bot-about" onDraft={setDraft} className="min-w-0 flex-1 cursor-text bg-transparent text-body leading-5" />
        </div>
        {draft !== undefined && (
          <p aria-hidden="true" className="mt-1 mb-0 text-right text-label text-faint tabular-nums">
            {draft.length}/{ABOUT_MAX}
          </p>
        )}
      </div>
    </section>
  );
}

/** 点开或点进去的一行。 */
export const deskLink = cn(rowBox, "w-full cursor-pointer text-left text-body text-text no-underline");

/** 行右边的下拉：宽度跟着选中的字走。 */
export function DeskSelect({ className, ...props }: ComponentProps<"select">) {
  return (
    <span className="relative flex max-w-[60%] shrink-0">
      <select className={cn("h-7.5 max-w-full min-w-0 cursor-pointer appearance-none field-sizing-content truncate rounded-control bg-card pr-7 pl-2.5 text-body text-text shadow-ring-control outline-none focus-visible:shadow-[0_0_0_2px_var(--color-primary)] disabled:cursor-progress disabled:text-muted", className)} {...props} />
      <Icon name="down" className="pointer-events-none absolute top-1/2 right-2 size-3.5 -translate-y-1/2 text-muted" />
    </span>
  );
}

/** 权限（`docs/confirm.md` §1.1）。`bot.toml` 里别的沙箱档位都算自动。 */
export function ModeGroup({ detail }: { detail: BotDetail }) {
  const { busy, save } = useSaveBot(detail.id);
  const readOnly = detail.sandbox === "read-only";
  return (
    <DeskGroup title={m.bot_mode()}>
      <DeskRow title={<label htmlFor="bot-mode">{m.bot_mode_approvals()}</label>}>
        <DeskSelect id="bot-mode" title={readOnly ? m.bot_mode_read_desc() : m.bot_mode_auto_desc()} value={readOnly ? "read-only" : "full"} disabled={busy} onChange={(event) => void save({ sandbox: event.target.value })}>
          <option value="full">{m.bot_mode_auto()}</option>
          <option value="read-only">{m.bot_mode_read()}</option>
        </DeskSelect>
      </DeskRow>
    </DeskGroup>
  );
}

/** 行右边的「⋯」，只有一项删除类的动作，点两次才做。 */
export function DeskRemove({ label, action, confirm, disabled, onRemove }: { label: string; action: string; confirm: string; disabled: boolean; onRemove: () => void }) {
  const [sure, setSure] = useState(false);
  return (
    <DropdownMenu onOpenChange={() => setSure(false)}>
      <DropdownMenuTrigger asChild>
        <IconButton name="more" size="sm" label={label} disabled={disabled} className="shrink-0 text-muted" />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-44">
        <DropdownMenuItem
          danger
          onSelect={(event) => {
            if (sure) return onRemove();
            event.preventDefault();
            setSure(true);
          }}
        >
          {sure ? confirm : action}
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** 弹窗顶上：标题和关闭。 */
export function DeskDialogHead({ title }: { title: string }) {
  return (
    <div className="flex items-center justify-between">
      <DialogTitle className="m-0 text-section-title font-semibold">{title}</DialogTitle>
      <DialogClose asChild>
        <IconButton name="x" label={m.close()} />
      </DialogClose>
    </div>
  );
}

/** 空的一节，卡里居中一句话。 */
export const deskNone = "flex min-h-14 items-center justify-center text-body text-faint";

/** 弹窗里写长文字的框。 */
export const deskTextarea =
  "block w-full resize-none rounded-card bg-surface px-3.5 py-3 text-body leading-5.5 text-text shadow-ring-control outline-none focus:shadow-[0_0_0_2px_var(--color-primary)]";
