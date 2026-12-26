import { useUsage } from "@komo/api";
import type { UsageSession, UsageTotals } from "@komo/protocol";
import { Link } from "@tanstack/react-router";
import { Spinner } from "@/components/spinner";
import { ChatMark, WorkerMark, workerTitle } from "@/features/sessions/worker";
import { errorText } from "@/lib/errors";
import { formatTokens } from "@/lib/format";
import { m } from "@/paraglide/messages.js";

const rowLink = "flex min-w-0 narrow:min-h-11 items-center gap-2 rounded-inner px-2 py-1.5 text-label leading-5 text-text no-underline transition-colors hover:bg-hover";
const hint = "shrink-0 text-small text-muted";
const usageRow = "flex items-baseline justify-between gap-3 border-b border-rule py-2 text-label";

function percent(rate: number | undefined): string {
  return rate === undefined ? m.bot_usage_unknown() : `${Math.round(rate * 100)}%`;
}

/** 缓存读 / 写：一次都没报是「未知」，部分报了的注明几次里报了几次。 */
function cacheText(value: number | undefined, reported: number, requests: number): string {
  if (value === undefined) return m.bot_usage_unknown();
  const text = formatTokens(value);
  return reported < requests ? m.bot_usage_partial({ value: text, reported: String(reported), requests: String(requests) }) : text;
}

const KIND_LABEL: Record<string, () => string> = {
  main: m.bot_usage_kind_main,
  normal: m.bot_usage_kind_normal,
  task: m.bot_usage_kind_task,
  cron: m.bot_usage_kind_cron,
};

/** bot 设置页的「用量」：近 7 天（用户时区）的合计、每天一条、最耗的会话与 worker。数来自 `GET /v1/usage`。 */
export function BotUsage({ botId }: { botId: string }) {
  const query = useUsage(botId, 7);
  const report = query.data;
  const bot = report?.bots.find((row) => row.bot === botId);
  return (
    <div className="py-3">
      {query.isError ? (
        <p className="m-0 text-label text-negative">{m.bot_usage_error({ message: errorText(query.error) })}</p>
      ) : !report ? (
        <Spinner small />
      ) : !bot || bot.totals.requests === 0 ? (
        <p className="m-0 text-label text-faint">{m.bot_usage_empty()}</p>
      ) : (
        <>
          <UsageTotalsRows totals={bot.totals} />
          <UsageDays days={bot.days} />
          {bot.sessions.length > 0 && <UsageSessions sessions={bot.sessions} />}
          <p className="mt-3 mb-0 text-small leading-4.5 text-faint">{m.bot_usage_footnote({ timezone: report.timezone })}</p>
        </>
      )}
    </div>
  );
}

function UsageTotalsRows({ totals }: { totals: UsageTotals }) {
  return (
    <>
      <div className={usageRow}>
        <span className="text-muted">{m.bot_usage_requests()}</span>
        <span className="num">{totals.requests}</span>
      </div>
      <div className={usageRow}>
        <span className="text-muted">{m.bot_usage_input()}</span>
        <span className="num">{formatTokens(totals.input)}</span>
      </div>
      <div className={usageRow}>
        <span className="text-muted">{m.bot_usage_cache_read()}</span>
        <span className="num">{cacheText(totals.cache_read, totals.cache_read_reported, totals.requests)}</span>
      </div>
      <div className={usageRow}>
        <span className="text-muted">{m.bot_usage_hit_rate()}</span>
        <span className="num">{percent(totals.hit_rate)}</span>
      </div>
      <div className={usageRow}>
        <span className="text-muted">{m.bot_usage_cache_write()}</span>
        <span className="num">{cacheText(totals.cache_write, totals.cache_write_reported, totals.requests)}</span>
      </div>
      <div className={usageRow}>
        <span className="text-muted">{m.bot_usage_output()}</span>
        <span className="num">{formatTokens(totals.output)}</span>
      </div>
      <div className={usageRow}>
        <span className="text-muted">{m.bot_usage_reasoning()}</span>
        <span className="num">{totals.reasoning === undefined ? m.bot_usage_unknown() : formatTokens(totals.reasoning)}</span>
      </div>
    </>
  );
}

/** 每天一行：日期、输入 token 的横条（相对这 7 天里最多的一天）、数与命中率。 */
function UsageDays({ days }: { days: { date: string; totals: UsageTotals }[] }) {
  const max = Math.max(1, ...days.map((day) => day.totals.input));
  return (
    <div className="mt-3">
      <h4 className="m-0 mb-1 text-small font-normal text-faint">{m.bot_usage_by_day()}</h4>
      {days.map(({ date, totals }) => (
        <div key={date} className="flex items-center gap-2 py-1 text-small">
          <span className="num w-11 shrink-0 text-muted">{date.slice(5)}</span>
          <span className="h-1.5 min-w-0 flex-1 rounded-full bg-hover">
            <span className="block h-full rounded-full bg-muted" style={{ width: `${(totals.input / max) * 100}%` }} />
          </span>
          <span className="num w-14 shrink-0 text-right">{totals.requests ? formatTokens(totals.input) : "—"}</span>
          <span className="num w-10 shrink-0 text-right text-muted">{totals.requests ? percent(totals.hit_rate) : ""}</span>
        </div>
      ))}
    </div>
  );
}

/** 最耗的会话与 worker：按输入 token 排，点进会话。 */
function UsageSessions({ sessions }: { sessions: UsageSession[] }) {
  return (
    <div className="mt-3">
      <h4 className="m-0 mb-1 text-small font-normal text-faint">{m.bot_usage_top_sessions()}</h4>
      {sessions.map((row) => (
        <Link key={row.session} to="/sessions/$sessionId" params={{ sessionId: row.session }} className={rowLink}>
          {row.kind === "task" ? <WorkerMark ring="" /> : row.kind === "cron" ? null : <ChatMark ring="" />}
          <span className="shrink-0 text-small text-muted">{(KIND_LABEL[row.kind] ?? m.bot_usage_kind_normal)()}</span>
          <span className="min-w-0 flex-1 truncate">{row.kind === "task" ? workerTitle(row.title, undefined) : row.title || row.session.slice(0, 8)}</span>
          <span className={hint}>
            {formatTokens(row.totals.input)} · {percent(row.totals.hit_rate)}
          </span>
        </Link>
      ))}
    </div>
  );
}
