import type { WireEvent } from "@komo/protocol";

/** 正文缓存：取到的那一截事件；`older` 是前面还有没取的，`olderCost` 是没取的那部分的已花（美元）。 */
export interface SessionEventsData {
  events: WireEvent[];
  next: number;
  older: boolean;
  olderCost?: number;
}

/**
 * 手上那截接上刚取回的尾部。尾部以刚取的为准；两截搭得上时保留手上更早的，中间缺了一段就只用刚取的
 * （缺的由往上滚时照常补）。
 */
export function mergeTail(held: SessionEventsData | undefined, tail: SessionEventsData): SessionEventsData {
  const first = tail.events[0]?.seq;
  if (!held || first === undefined || held.next < first) return tail;
  const earlier = held.events.filter((event) => event.seq < first);
  if (!earlier.length) return tail;
  const later = held.events.filter((event) => event.seq > tail.next);
  return { events: [...earlier, ...tail.events, ...later], next: Math.max(held.next, tail.next), older: held.older, olderCost: held.olderCost };
}

/** 只留最后约 `limit` 条；和 Gateway 的 `?last=` 一样往前补到每轮的开头，一轮不切开。 */
export function trimWindow(data: SessionEventsData, limit: number): SessionEventsData {
  const { events } = data;
  let start = Math.max(0, events.length - limit);
  const runs = new Set<string>();
  for (let scanned = events.length; scanned > start; ) {
    for (let i = start; i < scanned; i++) if (events[i].run_id) runs.add(events[i].run_id!);
    scanned = start;
    const first = events.findIndex((event, i) => i < start && !!event.run_id && runs.has(event.run_id));
    if (first >= 0) start = first;
  }
  if (start === 0) return data;
  let cost = data.olderCost;
  for (const event of events.slice(0, start)) {
    const spent = event.type === "message.assistant" ? (event.data as { cost_usd?: number } | undefined)?.cost_usd : undefined;
    if (typeof spent === "number") cost = (cost ?? 0) + spent;
  }
  return { ...data, events: events.slice(start), older: true, olderCost: cost };
}

/** 事件流带来的是完整事件；存之前去掉画对话用不到的工具输出正文（与 `?lean=true` 同样只留子调用）。 */
export function slimEvent(event: WireEvent): WireEvent {
  const data = event.data as { body?: { status?: unknown; result?: { calls?: unknown } } } | undefined;
  if (event.type !== "tool.result" || !data?.body) return event;
  const calls = data.body.result?.calls;
  return { ...event, data: { ...data, body: calls === undefined ? undefined : { status: data.body.status, result: { calls } } } } as WireEvent;
}
