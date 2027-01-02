import { IssueActions } from "@/features/activity/issue-actions";
import { ReplySource } from "./background-reply";
import { BotMessage } from "./bubble";
import { useConversation } from "./context";
import type { Item } from "./model";

/**
 * 投进对话的一句话（`line.reply`，docs/redesign.md §2.1）：一条普通的 Komo 消息，按时间顺序排在轮之间。
 * 停住的运行投进来的提问带介入句柄：那条介入还没答复（还在 `GET /v1/interventions` 里）时，下面给答复按钮。
 */
export function ReplyView({
  event,
  text,
  intervention,
  item,
}: {
  event: string;
  text: string;
  intervention?: string;
  /** 后台工作投进来的（带种类）：定时结果多一行来源，其余和普通的话一样画。 */
  item?: Extract<Item, { kind: "reply" }>;
}) {
  const { interventions } = useConversation();
  const open = intervention ? interventions.find((item) => item.handle === intervention) : undefined;
  if (item?.reply === "routine_result" && item.from) {
    // 定时结果：正文上面一行来源小字；正文开头给旧客户端看的「定时任务「名」：」不再重复
    const body = text.replace(/^定时任务「[^」]*」：/, "");
    return (
      <section className="mb-5">
        <ReplySource from={item.from} />
        <BotMessage message={{ event, text }} shown={body} className="mt-1" />
        {open && <IssueActions key={open.handle} item={open} />}
      </section>
    );
  }
  return (
    <section className="mb-5">
      <BotMessage message={{ event, text }} className="mt-4" />
      {open && <IssueActions key={open.handle} item={open} />}
    </section>
  );
}
