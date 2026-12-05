// 阶段 3 / 4 UI 用到的临时协议类型（阶段 6 由 `komo-kernel` 用 ts-rs 导出到
// `@komo/protocol/generated` 后删除本文件并切回 `@komo/protocol`）。

export type NestedCallState = "planned" | "started" | "completed" | "failed" | "uncertain";

/** 对应 `komo_kernel::protocol::nested::NestedCallView`。 */
export interface NestedCallView {
  id: string;
  tool: string;
  args: unknown;
  state: NestedCallState | string;
  elapsed_ms?: number;
  error?: string;
  output?: string;
}

/** 对应 `komo_kernel::protocol::orchestrate::CommandReply`。 */
export interface CommandReply {
  text: string;
  handle?: string;
}

/** 对应 `komo_kernel::protocol::orchestrate::AutomationSummary`。 */
export interface AutomationSummary {
  id: string;
  /** `"once"` / `"every"` / `"built-in"`。 */
  kind: string;
  title: string;
  schedule: string;
  next?: string;
  state: string;
  item?: string;
  session?: string;
  builtin?: boolean;
}

/** 对应 `komo_kernel::protocol::orchestrate::AutomationListResponse`。 */
export interface AutomationListResponse {
  automations: AutomationSummary[];
}

/** 对应 `komo_kernel::protocol::orchestrate::AutomationDetail`。 */
export interface AutomationDetail extends AutomationSummary {
  prompt: string;
  origin?: string;
}

/** 对应 `komo_kernel::protocol::orchestrate::AutomationRun`。 */
export interface AutomationRun {
  at: string;
  status: string;
  session?: string;
  run?: string;
  error?: string;
}

/** 对应 `komo_kernel::protocol::orchestrate::AutomationRunsResponse`。 */
export interface AutomationRunsResponse {
  runs: AutomationRun[];
}

/** 对应 `komo_kernel::protocol::orchestrate::AutomationCreateRequest`。 */
export interface AutomationCreateRequest {
  request_key: string;
  after_secs?: number;
  at?: string;
  every?: string;
  cron?: string;
  timezone?: string;
  item?: string;
  title?: string;
  prompt?: string;
  command?: string;
}

/** 对应 `komo_kernel::protocol::orchestrate::AreaMigrationResponse`。 */
export interface AreaMigrationResponse {
  scheduled: AutomationSummary[];
  unscheduled: string[];
}

/** 对应 `komo_kernel::protocol::http::TidyUpSetRequest`。 */
export interface TidyUpSetRequest {
  agent?: string;
  enabled: boolean;
}

export type LookAroundFrequency = "4h" | "2h" | "twice-daily" | "mornings";

/** 对应 `komo_kernel::protocol::http::LookAroundSetRequest`。 */
export interface LookAroundSetRequest {
  agent?: string;
  enabled?: boolean;
  every?: LookAroundFrequency;
  weekdays_only?: boolean;
  focus?: string;
}
