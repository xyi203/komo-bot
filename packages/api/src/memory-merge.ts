import type { MemoryChangesResponse } from "@komo/protocol";

/** 按轮取回来的记忆回执并进已有的：问过的这几轮整份换成新的（一轮可能从没有变成有），别的轮不动。 */
export function mergeMemoryChanges(previous: MemoryChangesResponse, fresh: MemoryChangesResponse, asked: readonly string[]): MemoryChangesResponse {
  const replaced = new Set([...asked, ...fresh.runs.map((r) => r.run)]);
  return { ...previous, runs: [...previous.runs.filter((r) => !replaced.has(r.run)), ...fresh.runs] };
}
