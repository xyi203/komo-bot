import { MemoryDoc } from "@/features/bots/memory-docs";
import { m } from "@/paraglide/messages.js";
import { Group } from "../controls";
import { SectionHead } from "../section-head";

/** 设置 → 通用 → 记忆：共享记忆（「关于你」，所有 bot 共用），逐行改、看历史（docs/memory-redesign.md §9）。 */
export function MemorySection() {
  return (
    <>
      <SectionHead title={m.settings_sec_memory()} description={m.mem_shared_hint()} />
      <Group>
        <div className="pb-5 [&>section]:mt-4">
          <MemoryDoc owner="shared" title={m.mem_shared_heading()} />
        </div>
      </Group>
    </>
  );
}
