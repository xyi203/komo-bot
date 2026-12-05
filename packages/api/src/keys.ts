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
  home: ["home-session"] as const,
  chats: ["chats"] as const,
  // 在 `chats` 前缀下：归档、恢复、删除后失效 `keys.chats` 一次，两个列表一起重取
  archivedChats: ["chats", "archived"] as const,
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
  memoryProvider: (query: string) => ["memories", "provider", query] as const,
  memoryRecall: (query: string) => ["memories", "recall", query] as const,
  sessions: {
    all: ["sessions"] as const,
    list: (all = false) => ["sessions", "list", { all }] as const,
    detail: (id: string) => ["sessions", "detail", id] as const,
  },
  session: (id: string) => ({
    events: ["session", id, "events"] as const,
    tree: ["session", id, "tree"] as const,
    changes: ["session", id, "changes"] as const,
  }),
  runs: {
    diff: (run: string, index: number) => ["runs", run, "diff", index] as const,
  },
};
