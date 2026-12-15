import { useModels } from "@komo/api";
import type { BotRow } from "@komo/protocol";
import { Icon } from "@/components/icon";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { openBotPanel } from "@/features/bots/bot-panel-store";
import { effortLabel, modelLabel } from "@/features/composer/effort";
import { chooseModel, useModelChoice } from "@/features/composer/model-choice";
import { m } from "@/paraglide/messages.js";

const chip =
  "inline-flex h-8 max-w-52 min-w-0 shrink cursor-pointer items-center gap-1 rounded-full px-2.5 text-label font-medium text-muted transition-colors hover:bg-hover-on-white hover:text-text max-[600px]:max-w-40";

/**
 * 模型胶囊（docs/redesign-product.md §4.2）：2026-12-15 起放在输入框的工具行里（原来在对话顶栏，窄屏还藏着），主对话显示 bot 自己的模型与推理强度，点开 bot 面板的「设置」去改；
 * 支线对话（worker 等）是下拉，选的模型与 effort 跟着下一条消息走（同原来加号菜单里的那两项）。
 */
export function ModelChip({ main, bot }: { main: boolean; bot?: BotRow }) {
  const models = useModels().data;
  const choice = useModelChoice();
  if (main && bot) {
    const name = models?.find((x) => x.id === bot.model)?.name || bot.model;
    const text = [modelLabel(name), bot.effort ? effortLabel(bot.effort) : ""].filter(Boolean).join(" · ");
    return (
      <button type="button" title={m.chat_model_main_hint()} onClick={() => openBotPanel("settings")} className={chip}>
        <span className="truncate">{text}</span>
      </button>
    );
  }
  const { current, efforts, effort, pick } = choice;
  if (!models?.length || !current) return null;
  const text = [modelLabel(current.name || current.id), effort ? effortLabel(effort) : ""].filter(Boolean).join(" · ");
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button type="button" aria-label={m.chat_model_pick({ model: text })} title={m.chat_model_pick({ model: text })} className={chip}>
          <span className="truncate">{text}</span>
          <Icon name="down" className="size-3.5 shrink-0" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" sideOffset={6}>
        <DropdownMenuLabel>{m.composer_model()}</DropdownMenuLabel>
        <DropdownMenuRadioGroup value={current.id} onValueChange={(id) => chooseModel({ model: id, effort: "" })}>
          {models.map((model) => (
            <DropdownMenuRadioItem key={model.id} value={model.id}>
              <span className="truncate">{modelLabel(model.name || model.id)}</span>
            </DropdownMenuRadioItem>
          ))}
        </DropdownMenuRadioGroup>
        {efforts.length > 0 && (
          <>
            <DropdownMenuLabel>{m.composer_effort()}</DropdownMenuLabel>
            <DropdownMenuRadioGroup value={effort} onValueChange={(value) => chooseModel({ ...pick, effort: value })}>
              <DropdownMenuRadioItem value="">{m.effort_default()}</DropdownMenuRadioItem>
              {efforts.map((value) => (
                <DropdownMenuRadioItem key={value} value={value}>
                  {effortLabel(value)}
                </DropdownMenuRadioItem>
              ))}
            </DropdownMenuRadioGroup>
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
