import { useCallback, useEffect, useState } from "react";
import { readStored, writeStored } from "@/lib/storage";

// 输入框里没发出去的文字按会话存在这个浏览器的 localStorage（`komo.draft.<会话>`）：
// 切到记忆 / 事项页、换会话、刷新或关掉标签页再回来都还在；发出去或删空就删掉这个键。

const PREFIX = "komo.draft.";
const keyOf = (session: string) => `${PREFIX}${session}`;

function forget(session: string) {
  try {
    window.localStorage.removeItem(keyOf(session));
  } catch {
    // 不记住而已
  }
}

/** 往某个会话的输入框预填一句话（目标页「和 Komo 聊这件事」）：写进同一个键，输入框挂上来时读到；框里已经有没发的字就不覆盖。 */
export function presetDraft(session: string, text: string) {
  if (readStored<string>(keyOf(session), (raw) => (typeof raw === "string" ? raw : undefined), "")) return;
  writeStored(keyOf(session), JSON.stringify(text));
}

// 挂着的输入框各自登记一个"换成这段文字"的回调：空对话的起手（`fillDraft`）点了就直接换进框里。
const fillers = new Map<string, (text: string) => void>();

/** 把一句话填进某个会话的输入框（空对话的起手，docs/redesign-product.md §4.2）：覆盖框里的字，不发送；输入框没挂着时写进草稿，挂上来时读到。 */
export function fillDraft(session: string, text: string) {
  const fill = fillers.get(session);
  if (fill) return fill(text);
  writeStored(keyOf(session), JSON.stringify(text));
}

/** 某个会话的文字草稿：初值从 localStorage 读，每次改动写回。 */
export function useDraftText(session: string) {
  const [text, setText] = useState(() => readStored<string>(keyOf(session), (raw) => (typeof raw === "string" ? raw : undefined), ""));
  const update = useCallback(
    (next: string) => {
      setText(next);
      // 存成 JSON 字符串：readStored 会先试 JSON.parse，裸存 "123" 读回来就成了数字
      if (next) writeStored(keyOf(session), JSON.stringify(next));
      else forget(session);
    },
    [session],
  );
  useEffect(() => {
    fillers.set(session, update);
    return () => {
      if (fillers.get(session) === update) fillers.delete(session);
    };
  }, [session, update]);
  return [text, update] as const;
}
