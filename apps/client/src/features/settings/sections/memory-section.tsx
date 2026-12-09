import { MemoryDoc } from "@/features/bots/memory-docs";
import { m } from "@/paraglide/messages.js";

/** 设置 → 记忆：共享记忆（「关于主人」，所有 bot 共用）整页，逐行改、看历史（docs/memory-redesign.md §9）。 */
export function MemorySection() {
  return <MemoryDoc owner="shared" title={m.mem_shared_heading()} hint={m.mem_shared_hint()} />;
}
