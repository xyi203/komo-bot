import { cronParse } from "@/lib/cron-text";
import { getLocale } from "@/paraglide/runtime.js";

export type ScheduleMode = "minutes" | "hours" | "daily" | "weekly" | "weekdays" | "custom";
export interface ScheduleFreq {
  mode: ScheduleMode;
  n: string;
  time: string;
  days?: number[];
  expr: string;
}

/** 表单现在写的是哪条表达式；写得不成样（空、越界）是 null。 */
export function exprOf(f: ScheduleFreq): string | null {
  const n = Number(f.n);
  switch (f.mode) {
    case "minutes":
      return Number.isInteger(n) && n >= 1 && n <= 59 ? `*/${n} * * * *` : null;
    case "hours":
      return Number.isInteger(n) && n >= 1 && n <= 23 ? `0 */${n} * * *` : null;
    case "weekly":
    case "weekdays":
    case "daily": {
      const hit = /^(\d{1,2}):(\d{2})$/.exec(f.time);
      if (!hit || Number(hit[1]) > 23 || Number(hit[2]) > 59) return null;
      const days = f.mode === "weekly" ? f.days?.join(",") : f.mode === "weekdays" ? "1-5" : "*";
      return days ? `${Number(hit[2])} ${Number(hit[1])} * * ${days}` : null;
    }
    case "custom":
      return f.expr.trim() || null;
  }
}

function numberOf(value: string) {
  if (/^\d+$/.test(value)) return Number(value);
  const digit = (s: string) => "零一二三四五六七八九".indexOf(s.replace("两", "二"));
  if (!value.includes("十")) return digit(value);
  const [tens, ones] = value.split("十");
  return (tens ? digit(tens) : 1) * 10 + (ones ? digit(ones) : 0);
}

export function parseSchedule(text: string): { freq: ScheduleFreq; prompt: string } | null {
  const source = text.trim();
  const english = /^(?:every\s+(day|weekday|sunday|monday|tuesday|wednesday|thursday|friday|saturday)|daily|weekdays)\s+(?:at\s+)?(\d{1,2})(?::(\d{2}))?\s*(am|pm)?(?:,\s*|\s+)(.+)$/i.exec(source);
  if (english) {
    const [, repeat, hours, minutes = "00", period, prompt] = english;
    let hour = Number(hours);
    if (hour > 23 || Number(minutes) > 59 || (period && (hour < 1 || hour > 12))
      || /^(?:and\b|to\b|am\b|pm\b|:|\d)/i.test(prompt)) return null;
    if (period) hour = hour % 12 + (period.toLowerCase() === "pm" ? 12 : 0);
    const day = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"].indexOf(repeat?.toLowerCase());
    const mode = day >= 0 ? "weekly" : /^(?:every\s+)?weekday/i.test(source) ? "weekdays" : "daily";
    return { freq: { mode, days: day >= 0 ? [day] : undefined, time: String(hour).padStart(2, "0") + ":" + minutes, n: "30", expr: "" }, prompt };
  }
  const prefix = /^(每天|每日|每个?工作日|工作日|每周([一二三四五六日天]))\s*(早上|上午|中午|下午|晚上|凌晨)?\s*/.exec(source);
  if (!prefix) return null;
  const [, repeat, day, period] = prefix;
  const clock = /^(\d{1,2}|[一二]?十[一二三四五六七八九]?|[一二两三四五六七八九])(?:[:：](\d{2})|[点时](?:(半)|(\d{1,2}|[一二三四五]?十[一二三四五六七八九]?|[一二三四五六七八九])分)?)/
    .exec(source.slice(prefix[0].length));
  if (!clock) return null;
  const [, hours, digits, half, words] = clock;
  const prompt = source.slice(prefix[0].length + clock[0].length).replace(/^\s*[，,、：:]?\s*/, "");
  if (!prompt || /^[，,、：:。秒\d]|^(一刻|三刻|到|至|(?:和|以及|或)?(?:早上|上午|中午|下午|晚上|凌晨)?[一二两三四五六七八九十\d]+[点时:：])/.test(prompt)) return null;
  let h = numberOf(hours);
  const min = half ? 30 : numberOf(digits ?? words ?? "0");
  if (h > 23 || min > 59 || (period && (h < 1 || h > 12))) return null;
  if (period === "下午" || period === "晚上" || (period === "中午" && h <= 2)) h = h % 12 + 12;
  if ((period === "凌晨" || period === "上午") && h === 12) h = 0;
  const time = [h, min].map((n) => String(n).padStart(2, "0")).join(":");
  const mode = day ? "weekly" : repeat.endsWith("工作日") ? "weekdays" : "daily";
  const days = day ? ["日一二三四五六".indexOf(day.replace("天", "日"))] : undefined;
  return { freq: { mode, days, time, n: "30", expr: "" }, prompt };
}

// 按绝对时间向前找，夏令时缺失的分钟自然跳过，重复的分钟分别命中。
export function nextSlot(expr: string, zone: string, now: number): number | null {
  const local = new Intl.DateTimeFormat("en-US", { timeZone: zone, weekday: "short", hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
  const parsed = cronParse(expr);
  if (!parsed || parsed.raw[2] !== "*" || parsed.raw[3] !== "*") return null;
  const [minutes, hours, , , days] = parsed.sets;
  const weekdays = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
  const limit = now + 15 * 86400000;
  for (let at = Math.floor(now / 60000) * 60000 + 60000; at <= limit; at += 60000) {
    const parts = local.formatToParts(at);
    const day = weekdays.indexOf(parts.find((p) => p.type === "weekday")!.value);
    const hour = Number(parts.find((p) => p.type === "hour")!.value);
    const minute = Number(parts.find((p) => p.type === "minute")!.value);
    if (days.has(day) && hours.has(hour) && minutes.has(minute)) return at;
  }
  return null;
}

export function slotLabel(at: number, zone: string) {
  return new Intl.DateTimeFormat(getLocale(), {
    timeZone: zone, month: "numeric", day: "numeric", weekday: "short", hour: "2-digit", minute: "2-digit", hourCycle: "h23",
  }).format(at);
}
