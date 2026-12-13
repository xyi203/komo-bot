import { expect, test } from "bun:test";
import { nextSlot, parseSchedule } from "../src/features/automations/schedule";
import { exprOf } from "../src/features/goals/schedule";
import { automationWhen, cronParse } from "../src/lib/cron-text";

test("中文描述回填可编辑的周五时间和任务", () => {
  const { freq, prompt } = parseSchedule("每周五下午六点，帮我整理这周完成的事情。")!;
  expect(prompt).toBe("帮我整理这周完成的事情。");
  expect(exprOf(freq)).toBe("0 18 * * 5");
  expect(exprOf({ ...freq, days: [1, 3, 5], time: "10:45" })).toBe("45 10 * * 1,3,5");
  expect(exprOf({ ...freq, days: [] })).toBeNull();
  expect(exprOf(parseSchedule("每个工作日 09:30 汇总日报")!.freq)).toBe("30 9 * * 1-5");
  expect(exprOf(parseSchedule("每周日早上八点半提醒我跑步")!.freq)).toBe("30 8 * * 0");
  expect(parseSchedule("每天9点分享数据")?.prompt).toBe("分享数据");
});

test("缺少时间、缺少任务和无效时间不回填", () => {
  for (const input of ["每周五收集进展", "每周五下午六点，", "每天九点半", "每天25:00查看进度", "每天10:61汇总"]) {
    expect(parseSchedule(input)).toBeNull();
  }
});

test("工作日多个时间不显示原始表达式，错误的字段不展开", () => {
  expect(automationWhen({ kind: "every", schedule: "0 9,13,18 * * 1-5" })).toBe("工作日 09:00、13:00、18:00");
  for (const expr of ["0 25 * * *", "0 9 * * 8", "0 9 * * 1-999999999", "*/0 9 * * *"]) expect(cronParse(expr)).toBeNull();
});

test("严格晚于此刻，按目标时区计算周末和半小时时差", () => {
  const fri = Date.parse("2026-12-11T10:00:00Z");
  expect(nextSlot("0 18 * * 5", "Asia/Shanghai", fri)).toBe(Date.parse("2026-12-18T10:00:00Z"));
  expect(nextSlot("0 18 * * 1-5", "Asia/Shanghai", fri)).toBe(Date.parse("2026-12-14T10:00:00Z"));
  expect(nextSlot("0 18 * * 5", "Asia/Kolkata", fri)).toBe(Date.parse("2026-12-11T12:30:00Z"));
  expect(() => nextSlot("0 9 * * *", "Unknown/Zone", fri)).toThrow();
});

test("夏令时跳过不存在的时间，回拨时保留第二个时刻", () => {
  const zone = "America/New_York";
  expect(nextSlot("30 2 * * *", zone, Date.parse("2026-03-08T06:00:00Z"))).toBe(Date.parse("2026-03-09T06:30:00Z"));
  expect(nextSlot("30 1 * * *", zone, Date.parse("2026-11-01T05:30:00Z"))).toBe(Date.parse("2026-11-01T06:30:00Z"));
});

test("英文定时区分中午与午夜，多次触发不能只取第一项", () => {
  expect(exprOf(parseSchedule("Every Friday at 6 pm, summarize the week.")!.freq)).toBe("0 18 * * 5");
  expect(exprOf(parseSchedule("Every weekday at 12:30 AM check reports")!.freq)).toBe("30 0 * * 1-5");
  expect(exprOf(parseSchedule("Daily at 12 pm, review notes")!.freq)).toBe("0 12 * * *");
  for (const text of ["每天9点和下午5点检查进度", "Every day at 2 pm and 4 pm check mail", "Daily 25:10 check mail", "Every day at 6pm"]) {
    expect(parseSchedule(text)).toBeNull();
  }
});
