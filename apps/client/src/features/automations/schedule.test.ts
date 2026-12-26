import assert from "node:assert/strict";
import test from "node:test";
import { automationWhen, cronParse } from "@/lib/cron-text";
import { exprOf, nextSlot, parseSchedule } from "./schedule";

test("中文描述回填可编辑的周五时间和任务", () => {
  const { freq, prompt } = parseSchedule("每周五下午六点，帮我整理这周完成的事情。")!;
  assert.equal(prompt, "帮我整理这周完成的事情。");
  assert.equal(exprOf(freq), "0 18 * * 5");
  assert.equal(exprOf({ ...freq, days: [1, 3, 5], time: "10:45" }), "45 10 * * 1,3,5");
  assert.equal(exprOf({ ...freq, days: [] }), null);
  assert.equal(exprOf(parseSchedule("每个工作日 09:30 汇总日报")!.freq), "30 9 * * 1-5");
  assert.equal(exprOf(parseSchedule("每周日早上八点半提醒我跑步")!.freq), "30 8 * * 0");
  assert.equal(parseSchedule("每天9点分享数据")?.prompt, "分享数据");
});

test("缺少时间、缺少任务和无效时间不回填", () => {
  for (const input of ["每周五收集进展", "每周五下午六点，", "每天九点半", "每天25:00查看进度", "每天10:61汇总"]) {
    assert.equal(parseSchedule(input), null);
  }
});

test("工作日多个时间不显示原始表达式，错误的字段不展开", () => {
  assert.equal(automationWhen({ kind: "every", schedule: "0 9,13,18 * * 1-5" }), "工作日 09:00、13:00、18:00");
  for (const expr of ["0 25 * * *", "0 9 * * 8", "0 9 * * 1-999999999", "*/0 9 * * *"]) assert.equal(cronParse(expr), null);
});

test("严格晚于此刻，按目标时区计算周末和半小时时差", () => {
  const fri = Date.parse("2026-12-11T10:00:00Z");
  assert.equal(nextSlot("0 18 * * 5", "Asia/Shanghai", fri), Date.parse("2026-12-18T10:00:00Z"));
  assert.equal(nextSlot("0 18 * * 1-5", "Asia/Shanghai", fri), Date.parse("2026-12-14T10:00:00Z"));
  assert.equal(nextSlot("0 18 * * 5", "Asia/Kolkata", fri), Date.parse("2026-12-11T12:30:00Z"));
  assert.throws(() => nextSlot("0 9 * * *", "Unknown/Zone", fri));
});

test("夏令时跳过不存在的时间，回拨时保留第二个时刻", () => {
  const zone = "America/New_York";
  assert.equal(nextSlot("30 2 * * *", zone, Date.parse("2026-03-08T06:00:00Z")), Date.parse("2026-03-09T06:30:00Z"));
  assert.equal(nextSlot("30 1 * * *", zone, Date.parse("2026-11-01T05:30:00Z")), Date.parse("2026-11-01T06:30:00Z"));
});

test("英文定时区分中午与午夜，多次触发不能只取第一项", () => {
  assert.equal(exprOf(parseSchedule("Every Friday at 6 pm, summarize the week.")!.freq), "0 18 * * 5");
  assert.equal(exprOf(parseSchedule("Every weekday at 12:30 AM check reports")!.freq), "30 0 * * 1-5");
  assert.equal(exprOf(parseSchedule("Daily at 12 pm, review notes")!.freq), "0 12 * * *");
  for (const text of ["每天9点和下午5点检查进度", "Every day at 2 pm and 4 pm check mail", "Daily 25:10 check mail", "Every day at 6pm"]) {
    assert.equal(parseSchedule(text), null);
  }
});
