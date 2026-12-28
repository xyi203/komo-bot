import { m } from "@/paraglide/messages.js";

/** Hindsight 的分类名；不认得的原样给。 */
export const kindName = (kind: string): string => ({ world: m.memory_provider_kind_world, experience: m.memory_provider_kind_experience, observation: m.memory_provider_kind_observation })[kind as "world"]?.() ?? kind;
