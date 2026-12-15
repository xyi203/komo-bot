/**
 * Query key 按资源组织：同一个资源的 key 共用前缀，失效时按前缀一次清掉。
 *
 * 会话列表（`sessions`）与单个会话的资源（`session(id)`）分在两个前缀下：SSE 帧一到就让列表失效，
 * 不能把整段事件历史也一起重取。
 */
export const keys = {
  health: ["health"] as const,
  authMe: ["auth", "me"] as const,
  authSessions: ["auth", "sessions"] as const,
  // 都在 `bots` 前缀下：失效 `keys.bots` 一次，列表、设置、活动一起重取
  bots: ["bots"] as const,
  bot: (id: string) => ["bots", "detail", id] as const,
  botActivity: (id: string) => ["bots", "activity", id] as const,
  botArchivedWorkers: (id: string) => ["bots", "archived-workers", id] as const,
  botMessages: (id: string) => ["bots", "messages", id] as const,
  activity: ["activity"] as const,
  activityOf: (bot?: string) => ["activity", bot ?? "all"] as const,
  workers: ["workers"] as const,
  worker: (id: string) => ["workers", id] as const,
  // 文档按归属（bot uuid 或 `shared`）：失效 `docs(owner)` 前缀一次，清单、各份文档、历史一起重取
  docs: (owner: string) => ["docs", owner] as const,
  doc: (owner: string, path: string) => ["docs", owner, "doc", path] as const,
  docRevisions: (owner: string, path: string) => ["docs", owner, "revisions", path] as const,
  docRevision: (owner: string, path: string, revision: number) => ["docs", owner, "revision", path, revision] as const,
  botRecall: (id: string, query: string) => ["bots", "recall", id, query] as const,
  models: ["models"] as const,
  memoryStatus: ["memories", "status"] as const,
  interventions: ["interventions"] as const,
  matters: ["matters"] as const,
  mattersAll: ["matters", "all"] as const,
  // 都在 `matters` 前缀下：目标有任何改动，失效一次 `keys.matters` 就连详情与运行历史一起重取
  matter: (id: string) => ["matters", "detail", id] as const,
  matterRuns: (id: string) => ["matters", "runs", id] as const,
  monitors: ["monitors"] as const,
  monitorsAll: ["monitors", "all"] as const,
  automations: ["automations"] as const,
  automationsAll: ["automations", "all"] as const,
  automation: (id: string) => ["automations", "detail", id] as const,
  automationRuns: (id: string) => ["automations", "runs", id] as const,
  areaMigration: ["automations", "area-migration"] as const,
  suggestions: ["suggestions"] as const,
  sessionSearch: (query: string, limit: number) => ["session-search", query, limit] as const,
  sessions: {
    all: ["sessions"] as const,
    list: (all = false) => ["sessions", "list", { all }] as const,
    detail: (id: string) => ["sessions", "detail", id] as const,
  },
  session: (id: string) => ({
    events: ["session", id, "events"] as const,
    tree: ["session", id, "tree"] as const,
    changes: ["session", id, "changes"] as const,
    memory: ["session", id, "memory"] as const,
    queue: ["session", id, "queue"] as const,
    model: ["session", id, "model"] as const,
  }),
  runs: {
    diff: (run: string, index: number) => ["runs", run, "diff", index] as const,
  },
  // 运行记录（看不见的后台会话）按 bot；每轮回执按会话
  runRecords: (agent: string) => ["run-records", agent] as const,
  runReceipts: (session: string) => ["run-receipts", session] as const,
};
