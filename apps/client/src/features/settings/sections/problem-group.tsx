import { actionableIssues, memoryProblem, reloadConfig, useConfigCheck, useMemoryStatus } from "@komo/api";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { m } from "@/paraglide/messages.js";
import { CardRow, FormError, Group, Notice, Pill, SettingsCard, TextButton } from "../controls";
import { withCode } from "../rich";
import { editErrorText } from "../use-config-edit";

/** 通用最上面的「要处理」：配置有提醒、改过的配置没装上、记忆服务连不上。都没有就整组不画。 */
export function ProblemGroup() {
  const check = useConfigCheck().data;
  const memory = useMemoryStatus();
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ bad?: boolean; text: string } | null>(null);

  const issues = actionableIssues(check?.issues ?? []);
  // 配置文件一改 Gateway 就自己装上；还旧着说明没装成，给个按钮再试并看原因
  const stale = !!check?.sources.some((s) => new Date(s.mtime).getTime() > new Date(check.loaded_at).getTime());
  const memoryDown = memoryProblem(memory.data) === "down";
  const config = issues.length > 0 || stale;
  if (!config && !memoryDown && !result) return null;

  const reload = async () => {
    setBusy(true);
    setResult(null);
    try {
      const { start_only } = await reloadConfig();
      await queryClient.invalidateQueries({ queryKey: ["config"] });
      setResult({ text: start_only.length ? m.config_reload_start_only({ keys: start_only.join(", ") }) : m.config_reload_done() });
    } catch (error) {
      setResult({ bad: true, text: m.config_reload_failed({ message: editErrorText(error) }) });
    }
    setBusy(false);
  };

  return (
    <Group title={m.settings_group_problems()}>
      {(config || result) && (
        <SettingsCard>
          {config && (
            <CardRow
              title={issues.length ? m.config_check_issues({ count: issues.length }) : m.config_stale()}
              control={
                <Button size="sm" disabled={busy} onClick={() => void reload()}>
                  {busy ? m.config_reloading() : m.config_reload()}
                </Button>
              }
            />
          )}
          {issues.map((issue, i) => (
            <div key={i} className="mt-3 text-label leading-5">
              <span className="flex flex-wrap items-center gap-2">
                <Pill tone={issue.severity === "error" ? "bad" : "wait"}>{issue.severity === "error" ? m.config_issue_error() : m.config_issue_warning()}</Pill>
                <span className="font-mono text-small [overflow-wrap:anywhere]">{issue.key}</span>
              </span>
              <p className="mt-1 mb-0 [overflow-wrap:anywhere]">{issue.message}</p>
            </div>
          ))}
          {result && (result.bad ? <FormError>{result.text}</FormError> : <Notice className={config ? undefined : "mt-0"}>{withCode(result.text)}</Notice>)}
        </SettingsCard>
      )}
      {memoryDown && (
        <SettingsCard>
          <CardRow
            title={m.memory_service_title()}
            desc={<span className="text-negative [overflow-wrap:anywhere]">{m.memory_service_down({ url: memory.data?.url ?? "", message: memory.data?.error ?? "" })}</span>}
            control={<TextButton onClick={() => void memory.refetch()}>{m.retry()}</TextButton>}
          />
        </SettingsCard>
      )}
    </Group>
  );
}
