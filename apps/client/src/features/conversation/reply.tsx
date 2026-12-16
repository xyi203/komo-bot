import { Markdown } from "@/components/markdown";
import { IssueActions } from "@/features/activity/issue-actions";
import { ReplySource, SuggestionsCardView, TidyReceiptView } from "./background-reply";
import { useConversation } from "./context";
import type { Item } from "./model";
import { suggestionsCardOf } from "./suggestion-cards";
import { ReplyTools } from "./tools";

/**
 * 投进对话的一句话（`line.reply`，docs/redesign.md §2.1）：一条普通的 Komo 消息，按时间顺序排在轮之间。
 * 停住的运行投进来的提问带介入句柄：那条介入还没答复（还在 `GET /v1/interventions` 里）时，下面给答复按钮。
 */
export function ReplyView({
  text,
  always,
  intervention,
  item,
}: {
  text: string;
  always: boolean;
  intervention?: string;
  /** 后台工作投进来的（带种类）：按 docs/redesign-product.md §4.2 的表画。 */
  item?: Extract<Item, { kind: "reply" }>;
}) {
  const { interventions } = useConversation();
  const open = intervention ? interventions.find((item) => item.handle === intervention) : undefined;
  // 回执：一行小字（来源 + 计数 + 详情 / 撤销），正文只给旧客户端与模型看；整理记忆同一次提的建议挂在下面（一条消息）
  if (item?.reply === "receipt" && (item.receipt?.type === "tidy_up" || item.receipt?.type === "soul")) {
    const card = suggestionsCardOf(item);
    return (
      <section className={card ? "mb-5" : "mb-4"}>
        {item.from && <ReplySource from={item.from} />}
        <TidyReceiptView receipt={item.receipt} />
        {card && <SuggestionsCardView card={card} titled={!item.from} />}
      </section>
    );
  }
  // 建议卡：来源一行（写明是谁提的），下面一张卡
  const card = item?.reply === "card" ? suggestionsCardOf(item) : undefined;
  if (item && card) {
    return (
      <section className="mb-5">
        {item.from && <ReplySource from={item.from} />}
        <SuggestionsCardView card={card} titled={!item.from} />
      </section>
    );
  }
  if (item?.reply === "routine_result" && item.from) {
    // 定时结果：正文上面一行来源小字；正文开头给旧客户端看的「定时任务「名」：」不再重复
    const body = text.replace(/^定时任务「[^」]*」：/, "");
    return (
      <section className="group/msg mb-5">
        <ReplySource from={item.from} />
        <Markdown text={body} className="mt-1" />
        <ReplyTools text={text} always={always} />
        {open && <IssueActions key={open.handle} item={open} />}
      </section>
    );
  }
  return (
    <section className="group/msg mb-5">
      <Markdown text={text} className="mt-4" />
      {/* 投进来的话没有"过程"，也不挂记忆：只有复制 */}
      <ReplyTools text={text} always={always} />
      {open && <IssueActions key={open.handle} item={open} />}
    </section>
  );
}
