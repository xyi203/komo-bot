import { keys, putSessionModel, useModels, useSessionModel } from "@komo/api";
import { useNavigate } from "@tanstack/react-router";
import type { SessionModel } from "@komo/protocol";
import * as Sheet from "@radix-ui/react-dialog";
import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { effortLabel, modelLabel } from "@/features/composer/effort";
import { useNarrow } from "@/lib/hooks";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { chipParts, effortBody, modelBody } from "./model-pick";

const chip =
  "inline-flex h-8 max-w-60 min-w-0 shrink cursor-pointer items-center gap-1 rounded-full px-2.5 text-label font-medium text-text transition-colors hover:bg-hover-on-white max-[600px]:max-w-44 max-[600px]:px-2";

/**
 * 输入框工具行的模型胶囊（docs/web.md §5）：「模型名 + 思考档位（灰一点）+ ▾」，主对话与 worker 都一样。
 * 点开**原地**选这个会话的模型与 effort（桌面下拉、窄屏底部弹层），`PUT /v1/sessions/{id}/model`：
 * 只影响这个会话，下一轮起生效（正在跑的那一轮不变）。底部留一个次要入口去改 bot 的默认模型。
 */
export function ModelChip({ sessionId, busy, bot }: { sessionId: string; busy: boolean; /** 这段对话归哪个 bot：去它的设置改默认模型。 */ bot?: string }) {
  const navigate = useNavigate();
  const models = useModels().data;
  const query = useSessionModel(sessionId);
  const queryClient = useQueryClient();
  const narrow = useNarrow();
  const [open, setOpen] = useState(false);
  const { refetch } = query;
  // 一轮跑完：「这一轮仍用原来的」该消失了
  useEffect(() => {
    if (!busy) void refetch();
  }, [busy, refetch]);
  const current = query.data;
  if (!models?.length || !current) return null;
  const parts = chipParts(models, current);
  const name = modelLabel(parts.name);
  const { effort, efforts } = parts;
  const label = [name, effort ? effortLabel(effort) : ""].filter(Boolean).join(" · ");

  const choose = async (body: { model?: string; effort?: string }) => {
    setOpen(false);
    try {
      const next = await putSessionModel(sessionId, body);
      queryClient.setQueryData<SessionModel>(keys.session(sessionId).model, next);
    } catch (error) {
      showToast(m.model_set_failed({ message: error instanceof Error ? error.message : String(error) }));
    }
  };
  const pickModel = (id: string) => {
    const body = modelBody(id, current);
    if (body) void choose(body);
    else setOpen(false);
  };
  const pickEffort = (value: string) => {
    const body = effortBody(value, current);
    if (body) void choose(body);
    else setOpen(false);
  };
  const toBot = () => {
    setOpen(false);
    if (bot) void navigate({ to: "/bots/$id/settings", params: { id: bot } });
  };
  const note = current.pending ? m.model_pending() : m.model_next_turn();

  const trigger = (
    <button type="button" aria-label={m.chat_model_pick({ model: label })} title={m.chat_model_pick({ model: label })} className={chip}>
      <Icon name="model" className="size-3.5 shrink-0 text-muted" />
      <span className="min-w-0 truncate">{name}</span>
      {effort && <span className="shrink-0 font-normal text-muted max-[380px]:hidden">{effortLabel(effort)}</span>}
      <Icon name="down" className="size-3.5 shrink-0 text-muted" />
    </button>
  );

  if (narrow) {
    return (
      <Sheet.Root open={open} onOpenChange={setOpen}>
        <Sheet.Trigger asChild>{trigger}</Sheet.Trigger>
        <Sheet.Portal>
          <Sheet.Overlay className="fixed inset-0 z-40 bg-[rgb(0_0_0/0.32)] data-[state=open]:animate-[fade-in_180ms_ease]" />
          <Sheet.Content
            aria-describedby={undefined}
            className="fixed inset-x-0 bottom-0 z-45 max-h-[80dvh] overflow-y-auto rounded-t-dialog bg-card pb-[max(0.75rem,var(--safe-bottom))] text-text shadow-[var(--shadow-ring),0_-12px_40px_rgb(0_0_0/0.14)] outline-none data-[state=open]:animate-[sheet-up_220ms_var(--ease-out-expo)]"
          >
            <div aria-hidden="true" className="mx-auto mt-2 h-1 w-9 rounded-full bg-active" />
            <Sheet.Title className="px-5 pt-3 pb-1 text-label font-medium text-muted">{m.composer_model()}</Sheet.Title>
            <SheetList>
              {models.map((model) => (
                <SheetRow key={model.id} checked={model.id === current.model} onClick={() => pickModel(model.id)}>
                  {modelLabel(model.name || model.id)}
                </SheetRow>
              ))}
            </SheetList>
            {efforts.length > 0 && (
              <>
                <div className="px-5 pt-3 pb-1 text-label font-medium text-muted">{m.composer_effort()}</div>
                <SheetList>
                  {efforts.map((value) => (
                    <SheetRow key={value} checked={value === effort} onClick={() => pickEffort(value)}>
                      {effortLabel(value)}
                    </SheetRow>
                  ))}
                </SheetList>
              </>
            )}
            <p className="px-5 pt-3 pb-1 text-small text-muted">{note}</p>
            <div className="flex flex-col px-2 pt-1">
              {current.custom && (
                <button type="button" onClick={() => void choose({ model: "", effort: "" })} className="min-h-11 cursor-pointer rounded-inner px-3 text-left text-read text-text hover:bg-hover">
                  {m.model_reset()}
                </button>
              )}
              {bot && (
                <button type="button" onClick={toBot} className="min-h-11 cursor-pointer rounded-inner px-3 text-left text-read text-muted hover:bg-hover">
                  {m.model_bot_default()}
                </button>
              )}
            </div>
          </Sheet.Content>
        </Sheet.Portal>
      </Sheet.Root>
    );
  }

  return (
    <DropdownMenu open={open} onOpenChange={setOpen}>
      <DropdownMenuTrigger asChild>{trigger}</DropdownMenuTrigger>
      <DropdownMenuContent align="end" side="top" sideOffset={8} className="min-w-56">
        <DropdownMenuLabel>{m.composer_model()}</DropdownMenuLabel>
        <DropdownMenuRadioGroup value={current.model} onValueChange={pickModel}>
          {models.map((model) => (
            <DropdownMenuRadioItem key={model.id} value={model.id}>
              <span className="truncate">{modelLabel(model.name || model.id)}</span>
            </DropdownMenuRadioItem>
          ))}
        </DropdownMenuRadioGroup>
        {efforts.length > 0 && (
          <>
            <DropdownMenuLabel>{m.composer_effort()}</DropdownMenuLabel>
            <DropdownMenuRadioGroup value={effort} onValueChange={pickEffort}>
              {efforts.map((value) => (
                <DropdownMenuRadioItem key={value} value={value}>
                  {effortLabel(value)}
                </DropdownMenuRadioItem>
              ))}
            </DropdownMenuRadioGroup>
          </>
        )}
        <DropdownMenuSeparator />
        <DropdownMenuLabel className="max-w-64 text-small font-normal text-muted">{note}</DropdownMenuLabel>
        {current.custom && <DropdownMenuItem onSelect={() => void choose({ model: "", effort: "" })}>{m.model_reset()}</DropdownMenuItem>}
        {bot && (
          <DropdownMenuItem onSelect={toBot} className="text-muted">
            {m.model_bot_default()}
          </DropdownMenuItem>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function SheetList({ children }: { children: ReactNode }) {
  return <div className="flex flex-col px-2">{children}</div>;
}

function SheetRow({ checked, onClick, children }: { checked: boolean; onClick: () => void; children: ReactNode }) {
  return (
    <button
      type="button"
      role="menuitemradio"
      aria-checked={checked}
      onClick={onClick}
      className={cn("flex min-h-11 cursor-pointer items-center gap-2 rounded-inner px-3 text-left text-read hover:bg-hover", checked ? "font-medium text-text" : "text-text")}
    >
      <span className="min-w-0 flex-1 truncate">{children}</span>
      {checked && <Icon name="check" className="size-4 shrink-0" />}
    </button>
  );
}
