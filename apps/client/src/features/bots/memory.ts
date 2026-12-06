import type { MemoryScope } from "@komo/protocol";
import { m } from "@/paraglide/messages.js";

/** 作用域的显示名：个人是"个人"，其余写项目 / 环境 / 助手。 */
export const scopeName = (s: MemoryScope): string =>
  s.kind === "personal" ? m.memory_scope_personal() : s.kind === "project" ? s.project_id : s.kind === "environment" ? m.memory_scope_environment({ id: s.instance_id }) : m.memory_scope_agent({ id: s.agent_id });

/** Hindsight 的分类名；不认得的原样给。 */
export const kindName = (kind: string): string => ({ world: m.memory_provider_kind_world, experience: m.memory_provider_kind_experience, observation: m.memory_provider_kind_observation })[kind as "world"]?.() ?? kind;
