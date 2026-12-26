import { useRunRecords } from "@komo/api";
import type { RunRecord } from "@komo/protocol";
import { Link } from "@tanstack/react-router";
import { formatDateTime, formatStamp } from "@/lib/format";
import { m } from "@/paraglide/messages.js";

// bot 设置页「排查问题」里的运行记录（docs/redesign-product.md §5、§9）：每次定时运行、主动看看、watchdog 的会话是看不见的后台对话，
// 不进会话列表与侧栏，在这里按时间倒序列出，点开是那次运行的对话和执行步骤。新建的到保留期自动逻辑删除，存量迁移来的不删。

const KIND: Record<string, () => string> = {
  look_around: () => m.bg_runs_kind_look_around(),
  routine: () => m.bg_runs_kind_routine(),
  watchdog: () => m.bg_runs_kind_watchdog(),
  other: () => m.bg_runs_kind_other(),
};

export function RunRecords({ id }: { id: string }) {
  const records = useRunRecords(id);
  if (records.isLoading) return null;
  const runs = records.data?.runs ?? [];
  const days = records.data?.retention_days ?? 0;
  return (
    <section className="px-2">
      <p className="m-0 text-label text-muted">{days > 0 ? m.bg_runs_retention({ days }) : m.bg_runs_keep_forever()}</p>
      {runs.length === 0 ? (
        <p className="m-0 mt-3 text-label text-faint">{m.bg_runs_empty()}</p>
      ) : (
        <ul className="m-0 mt-2 flex list-none flex-col p-0">
          {runs.map((run) => (
            <RunRow key={run.session} run={run} />
          ))}
        </ul>
      )}
    </section>
  );
}

function RunRow({ run }: { run: RunRecord }) {
  return (
    <li>
      <Link
        to="/sessions/$sessionId"
        params={{ sessionId: run.session }}
        hash="steps"
        className="-mx-2 flex items-baseline gap-2 rounded-inner px-2 py-1.5 text-label text-text no-underline transition-colors hover:bg-hover"
      >
        <span className="shrink-0 text-muted">{(KIND[run.kind] ?? KIND.other)()}</span>
        <span className="min-w-0 flex-1 truncate">{run.title}</span>
        {run.running && <span className="shrink-0 text-accent">{m.bg_runs_running()}</span>}
        <span className="shrink-0 text-small text-faint" title={formatDateTime(run.created_at)}>
          {formatStamp(run.created_at)}
        </span>
        <span className="shrink-0 text-small text-faint">
          {run.delete_after ? m.bg_runs_delete_at({ date: formatStamp(run.delete_after) }) : m.bg_runs_kept()}
        </span>
      </Link>
    </li>
  );
}
