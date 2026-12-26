import { Link } from "@tanstack/react-router";
import { Icon } from "@/components/icon";
import { cn } from "@/lib/utils";
import { weekday } from "@/lib/cron-text";
import { m } from "@/paraglide/messages.js";
import { firingLabel, formatWhen, type FiringStatus } from "@/features/items/model";
import { Hint, Input, Label, Pill, rowClass, Select } from "@/features/items/parts";

// Automation 页的「新建」弹层与运行记录要用的定时表单件（原来在 features/items/schedule.tsx，Item 不再自己管定时后只剩这里用）。

/** 开关：暂停 / 恢复定时。 */
export function Switch({ on, busy, label, onToggle }: { on: boolean; busy: boolean; label: string; onToggle: () => void }) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      aria-label={label}
      title={label}
      disabled={busy}
      onClick={onToggle}
      className={cn(
        "relative mt-0.5 h-5 w-9 narrow:after:absolute narrow:after:-inset-y-3 narrow:after:-inset-x-1 shrink-0 cursor-pointer rounded-full transition-colors disabled:cursor-progress disabled:opacity-60",
        on ? "bg-primary" : "bg-control",
      )}
    >
      <span className={cn("absolute top-0.5 left-0.5 size-4 rounded-full shadow-sm transition-transform", on ? "translate-x-4 bg-on-primary" : "bg-white")} />
    </button>
  );
}

export type ScheduleMode = "minutes" | "hours" | "daily" | "weekly" | "weekdays" | "custom";
export interface ScheduleFreq {
  mode: ScheduleMode;
  n: string;
  time: string;
  days?: number[];
  expr: string;
}

export const browserZone = () => Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";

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

function timeZones(): string[] {
  try {
    return Intl.supportedValuesOf("timeZone");
  } catch {
    return [];
  }
}

export function ScheduleFields({
  freq,
  onFreqChange,
  zone,
  onZoneChange,
}: {
  freq: ScheduleFreq;
  onFreqChange: (patch: Partial<ScheduleFreq>) => void;
  zone: string;
  onZoneChange: (zone: string) => void;
}) {
  return (
    <>
      <Label htmlFor="sc-mode">{m.goal_schedule_when()}</Label>
      <Select id="sc-mode" value={freq.mode} onChange={(event) => onFreqChange({ mode: event.target.value as ScheduleMode })}>
        <option value="daily">{m.goal_freq_daily()}</option>
        <option value="weekly">{m.au_weekly()}</option>
        <option value="weekdays">{m.au_workdays()}</option>
        <option value="hours">{m.goal_freq_hours()}</option>
        <option value="minutes">{m.goal_freq_minutes()}</option>
        <option value="custom">{m.goal_freq_custom()}</option>
      </Select>
      {freq.mode === "weekly" && (
        <div role="group" aria-label={m.au_days()} className="mt-2 grid grid-cols-7 gap-1">
          {[1, 2, 3, 4, 5, 6, 0].map((day) => {
            const days = freq.days ?? [];
            const selected = days.includes(day);
            return (
              <button
                key={day}
                type="button"
                aria-pressed={selected}
                onClick={() => onFreqChange({ days: selected ? days.filter((d) => d !== day) : [...days, day].sort() })}
                className={cn("min-h-9 cursor-pointer rounded-control text-label narrow:min-h-11", selected ? "bg-primary text-on-primary" : "bg-raised hover:bg-hover")}
              >
                {weekday(day)}
              </button>
            );
          })}
        </div>
      )}
      {(freq.mode === "daily" || freq.mode === "weekly" || freq.mode === "weekdays") && (
        <Input aria-label={m.goal_freq_time()} type="time" required value={freq.time} onChange={(event) => onFreqChange({ time: event.target.value })} className="mt-2" />
      )}
      {(freq.mode === "minutes" || freq.mode === "hours") && (
        <div className="mt-2 flex items-center gap-2 text-label">
          {m.goal_freq_every()}
          <Input
            aria-label={m.goal_freq_every()}
            type="number"
            min={1}
            max={freq.mode === "minutes" ? 59 : 23}
            required
            value={freq.n}
            onChange={(event) => onFreqChange({ n: event.target.value })}
            className="w-20"
          />
          {freq.mode === "minutes" ? m.goal_freq_unit_minutes() : m.goal_freq_unit_hours()}
        </div>
      )}
      {freq.mode === "custom" && (
        <>
          <Input aria-label={m.goal_freq_custom()} required value={freq.expr} onChange={(event) => onFreqChange({ expr: event.target.value })} className="mt-2 font-mono text-label" placeholder="30 9 * * 1-5" />
          <Hint className="mt-1.5">{m.goal_freq_custom_hint()}</Hint>
        </>
      )}

      <Label htmlFor="sc-zone">{m.goal_schedule_zone()}</Label>
      <Input id="sc-zone" list="sc-zones" required value={zone} onChange={(event) => onZoneChange(event.target.value)} placeholder="Asia/Shanghai" />
      <datalist id="sc-zones">
        {timeZones().map((tz) => (
          <option key={tz} value={tz} />
        ))}
      </datalist>
    </>
  );
}

// ---- 运行记录 ----

function RunDot({ status, waiting }: { status: string; waiting?: boolean }) {
  return (
    <span
      aria-hidden="true"
      className={cn(
        "mt-2 size-2 shrink-0 rounded-full",
        waiting
          ? "border-[1.5px] border-wait-dot"
          : status === "error"
            ? "bg-negative"
            : status === "queued"
              ? "animate-breathe bg-accent"
              : status === "skipped"
                ? "border-[1.5px] border-dashed border-faint"
                : "bg-faint",
      )}
    />
  );
}

const FIRING_STATUSES = new Set<string>(["queued", "ok", "error", "waiting", "skipped"]);

export function CronRunRow({
  at,
  status,
  session,
  error,
  waiting,
  onNavigate,
}: {
  at: string;
  status: string;
  session?: string;
  error?: string;
  waiting?: boolean;
  onNavigate?: () => void;
}) {
  const isWaiting = waiting || status === "waiting";
  const prominent = isWaiting || status === "fired" || status === "error" || status === "queued";
  const label = isWaiting
    ? m.goal_task_waiting()
    : FIRING_STATUSES.has(status)
      ? firingLabel(status as FiringStatus)
      : status === "fired"
        ? m.automation_status_fired()
        : status;
  const body = (
    <>
      <RunDot status={status} waiting={isWaiting} />
      <span className="min-w-0">
        <span className={cn("flex flex-wrap items-center gap-x-2 leading-6", prominent ? "font-semibold text-text" : "font-normal text-muted")}>
          {label}
          {isWaiting && <Pill tone="wait">{m.goal_task_waiting()}</Pill>}
        </span>
        {error && <span className={cn("block text-small leading-4.5 [overflow-wrap:anywhere]", status === "error" ? "text-negative" : "text-muted")}>{error}</span>}
      </span>
      <span className="flex items-center gap-1 text-small leading-6 text-faint tabular-nums">
        {formatWhen(at)}
        {session && <Icon name="right" className="size-3" />}
      </span>
    </>
  );
  const cls = cn(rowClass, "grid grid-cols-[8px_minmax(0,1fr)_auto] items-start gap-x-3 py-2 text-label text-text no-underline");
  return session ? (
    <Link to="/sessions/$sessionId" params={{ sessionId: session }} onClick={onNavigate} className={cls}>
      {body}
    </Link>
  ) : (
    <div className={cls}>{body}</div>
  );
}

