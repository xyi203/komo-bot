# AGENTS.md

Guidance for coding agents working in this repository. `CLAUDE.md` is a
symlink to this file — edit `AGENTS.md` only.

komo v0.8 is a **from-scratch** Rust personal-agent framework. The design is
`docs/komo_bot.md` (its §9 Memory lives in `docs/memory.md`, same section
numbers) and it is the single source of truth: when this file and
the design disagree, the design wins and this file is wrong. Nothing here
carries over from the implementation on `main`; do not read that branch for
patterns.

## Commands

```bash
cargo build                    # cold build budget ≤ 60s (§13.4)
cargo test --workspace         # ALWAYS --workspace; ~10 min cold — from komo's
                               # bash tool pass timeout_secs ≥ 900
scripts/install-local.sh       # release build → ~/.local/bin/komo (atomic) + web shell → ~/.local/bin/web → gateway restart;
                               # --web-only rebuilds/swaps just the web (no restart needed), --no-web skips it;
                               # worktrees share the main checkout's target/

cargo fmt --check
cargo tree -d                  # duplicate versions must be attributed to the dependency that brings them
cargo build --timings          # rerun at the end of every phase, record in docs

pnpm install                   # root pnpm workspace (docs/clients.md): apps/client + packages/{protocol,api}
pnpm build | lint | typecheck  # build → apps/client/dist/client (static shell, SPA mode); `pnpm dev` proxies to the local Gateway
cargo test -p komo-kernel --features ts   # protocol → TS bindings are current (KOMO_UPDATE_TS=1 regenerates packages/protocol)

pnpm desktop:dev               # macOS Electron 壳（apps/desktop，docs/clients.md §6.3）：先建 SPA 再起 Electron
pnpm desktop:build             # 未签名的 .app（release/mac-arm64/），本机冒烟；pnpm desktop:dist 出 dmg/zip

komo init                      # write a minimal commented config.toml + 0600 .env (never overwrites)
komo web [--no-open]           # start Gateway if needed → open its URL; the web client logs in via OIDC → cookie session (Gateway serves [web] dir unless `[web] serve = false`); bare `komo` does the same
komo gateway [--foreground] | gateway status|stop|restart
komo config check | config reload
komo session list|delete|purge|export SESSION_ID [-o FILE]   # export = pi v3 树形 JSONL
komo session search 关键词     # 跨会话找回（标题与正文）
komo bg list [--all] | bg wait HANDLE [--timeout S] | bg stop HANDLE   # 只管转后台的 bash 与让出的脚本（后台作业）：清单、等结果、停；没有独立的监听，等条件用 automation --precheck --once（docs/slim.md §4、§5）
komo worker start|send|status|list|stop   # 后台 worker：start / send 在 Run 里跑（KOMO_SESSION/KOMO_RUN/KOMO_CALL，请求键 cli:{run}:{hash}，--again 强制新建）；stop 收短号或会话 id
komo automation create|list|show|remove|run|runs   # 一次性 --after|--at（定时唤醒 wake.fire）与重复 --every|--cron（Cron，独立的 automations 表，--item 可选）；带 --precheck 时可加 --once（预检过一次就叫醒登记的会话并结束）与 --until（截止）
komo intervention list|show|answer
komo tidy-up set --on|--off  # MEMORY.md 的每日整理（默认开，也列在 automation list 里）；`komo memory forget --fact "<原文>"` 把 MEMORY.md 的一行移进 archive
komo memory add|replace|forget|read|write|apply [--shared] · komo soul edit   # bot 与共享记忆（关于用户）的文档存 aux.db，{bot_dir}、<数据目录>/shared 下是只读投影；add --until 到期自动移走；MEMORY 上限 4 KB（共享 2 KB）；权限按调用会话定（docs/memory-redesign.md §5.2）
komo memory … | komo item add|set|comment [--ask]|done|cancel|link|reassign|list|show（原 goal，`komo goal` 旧名仍可用；`komo area` 已删，没有 next / due / park / wait / schedule，docs/slim.md §6；`answer` 只给用户侧）| komo skills … | komo doctor
komo update                    # swap the on-disk binary from the GitHub release (§13.6)
```

The full command table is §3 of the design.

## Crate layout (§13.4)

```text
komo-kernel    value types, `durable/` (entry · conversation · task · submission ·
               document records, context derivation, fork, Task state machine,
               compaction logic, `Storage` trait + in-memory impl + conformance,
               `pi_tree` / `legacy_events` projections), cron math, wire protocol, core traits. No tokio, no I/O.
               lib.rs is module declarations only.
komo-store     `durable/`: `Line` (the single commit line), Turso `Storage`, DDL,
               blob writes, id high-water mark — raw `turso`, no toasty.
               Plus `aux.db`: toasty models + *_TABLE_DDL · repositories (cron,
               memory; the retired `deliveries` table keeps its DDL, nothing reads or writes it) · tool_output · session_dir / purge (Session directory
               paths, pre-purge reference check). The only crate that sees
               toasty/turso.
komo-llm       Model layer: protocol adapters (stateless `ModelStream`, `RoutingStream`,
               `codex_auth`) · telemetry (model-call spans) · effort table · `Secrets`
               (credential values). Depends on kernel only.
komo-config    config.toml / .env parse + validate · `ConfigHolder` (hot reload) · `edit`.
               Depends on kernel + llm.
komo-tools     tools/{read,edit,bash,codemode,mcp} (called inside codemode scripts; the model sees
               only `codemode`) · tool catalog (`executor::ToolExecutor`) · codemode (worker +
               `ScriptEngine` seam, djs TS/JS engine) · MCP client + login · child-process
               registry. Depends on kernel + llm; no store, no durable engine (the harness
               drives tool tasks). Orchestration is `komo` commands, not tools.
komo-items     Items (`ItemManager`, formerly goals / areas, docs/slim.md §6) · the secret filter and "what the user said
               in this Run" evidence shared with the retain pump. Depends on kernel only.
               (Memory itself is Hindsight: the retain pump, recall / retain / migrate routes and the
               Hindsight adapter live in gateway `memory/`; the two Durable seams — `SessionEvents`,
               `MemoryWorkLog` — in runtime `durable::memory`. See docs/lean.md §5.)
komo-runtime   `durable/`: Task engine + harness (generation / tool / inbox /
               compaction / orchestration / codemode / landing, the agent loop organised
               by pi's hooks) · `durable::memory` · cron scheduler.
komo-agent     AgentProfile → 能力面选择 · skills 发现与目录 · 编排操作名 ·
               系统段装配（context：system_sections、task_contract_block、project_update_block，压缩摘要提示）。
               只依赖 kernel，不执行；runtime 不依赖它，Gateway 组装两边。
               值类型（AgentProfile/AgentSurface）留在 kernel。
komo-gateway   axum routes (`http/v2`) · `service/durable` (DurableCore + hooks; chats/ ·
               sessions/ · submit/ · interventions/ · feed/ · background/) · SSE · auth · lock/discovery ·
               web (Host guard · static shell, switchable) · push (Web Push: VAPID + subscriptions) ·
               telegram (fallback entry: operator-only long poll, text in/out, notices) ·
               memory (Hindsight backend + retain pump + recall / retain / migrate, docs/lean.md §5) · launchd/systemd · web attachment inbox ·
               intervention rendering · config reload.
komo-client    HTTP + SSE client · discovery · command output (CLI subcommands).
               Depends on kernel only.
komo (bin)     clap dispatch only (incl. the hidden `__codemode-worker`, whose
               body is `komo_tools::codemode::worker::run`).
```

Dependencies point downward only: `kernel ← llm ← config ← tools ← runtime`,
`kernel ← store ← runtime`, `kernel ← items`, `runtime ← gateway`,
`kernel ← agent ← gateway`, and `kernel ← client`, meeting in the bin (which also
takes `komo-tools` for `__codemode-worker`). Gateway uses llm / config / tools / items
types directly.
`gateway` never sees toasty; `runtime` and the four crates under it never
see axum and never depend on `agent`; only `runtime` (besides gateway)
depends on `store`; `client` knows only protocol types.
Inside `komo-gateway`, `http/` depends on `service/`, never the other way: a service
that needs something an HTTP handler builds (summaries, aggregations) takes it from a
`service/` module both share, and service functions return `OperationError`, not
`ApiFailure`. The one exception is `service::start` wiring the router at boot.

## Rules that are structural, not stylistic

- **Gateway is the only process that opens state.** The CLI goes over
  HTTP/SSE (as do the web clients); there is no direct-db path (§3).
- **`durable.db` is the single authority** (§8.2): conversation content
  (entries), Run/call state (tasks, submissions), mutable state (documents),
  lifecycle — one commit line, one transaction per commit, nothing observable
  before it commits. Big bodies (tool output, images, artifacts) live in the
  Session directory as *side-effect products*: write the file and sync it
  first, then commit the entry that references it. There is no second
  authority and no events.jsonl (that is only the export format).
- **Entries are immutable.** Cancellation, interjection, compaction, decay are
  appended entries; rewriting is a write entry's `edits` (replace/omit a
  target's model view) or `head` (where context starts), never an update
  (§8.1, §8.3).
- **There is no Policy and no approval** (§7, removed 2026-10-11). What the
  model asks, komo executes once the tool's own `prepare` and the capability
  surface accept it; `Tool::execute` takes the `ExecutionPlan`. One exception
  (`docs/confirm.md`): a Run started by a trigger (cron, wake, task
  result, task session) calling a tool declared `outward` is refused with the next
  step (`komo item comment --ask`); the owner's answer wakes a Run that counts as attended
  — nothing waits, no confirm card, no rule table. Nothing
  migrates from the old store (§8): old `sessions/*/events.jsonl` and
  `state.db*` stay on disk, unread.
- **The only hard limit lives in the tools:** `edit` refuses komo's own
  state (`sessions/`, `durable.db*`, `aux.db*`, `runtime/`, `.env` under the data dir; the
  list also keeps the old `state.db*`).
  bash cannot be stopped; real boundaries come only from an execution
  environment (codemode's djs engine: pure `no_std` JS/TS VM with no direct
  filesystem, network, env, or subprocess access — all external I/O goes through
  `tools.*`; it runs in a `komo __codemode-worker` child the host can kill).
- **Side effects are an effect sandwich** (§8.5): commit the intent (the
  `komo.live` slot + the `execute` checkpoint carrying the full
  `ExecutionPlan`), do the effect, finish the blob (sync → rename → sync dir),
  then commit the result entry. No intent, no effect; no blob before its
  reference. Effects that are not tools (task spawn, background-job registration, cron
  firing) do the same: effect and checkpoint advance in one commit, the result
  in the next.
- **Recovery follows the §5 table of `docs/storage-durable.md` (§8.4, §8.6):**
  `running` tasks go back to `pending` and resume at their checkpoint phase (after an unclean
  shutdown — no `closed: true` in the `komo.engine` document — each also counts a restart; at 5 in a
  row it is blocked until an operator answers `resolve` / `abandon`);
  a tool task at `execute` first reuses a complete, hash-checked `output.json`,
  then reruns only when both the stored replay policy and the tool's current
  `Tool::replay` are `Safe` (default `Unsafe`), otherwise it settles as
  `uncertain` with the `.partial` tail and goes to the model — the engine never
  silently re-runs it. A recorded live child process is `probe`d every beat
  (`Unknown` counts as alive) before that decision. Startup reconcile only
  checks that referenced blobs are readable; one that is not faults that task.
- **Tool result 的模型视图只有一处投影**（`komo-kernel/src/projection.rs`），**收尾时算一次、
  存进结果 entry 的 `model`**，所以"刚跑完"与"重启后回放"逐字节相同（存下的就是那份）。
  输入只有落盘的事实（完整 `output.json` / stdout / stderr blob）。full 视图放得下
  （30 KiB 且 2000 行以内；30 KiB 也是上限，配置只能往小调——模型后端超过约 25000 token 会把整条
  结果换掉）就给全文，放不下给头 12 KiB 与尾 12 KiB 的整行、中间一行写明省了多少；超限时必须给出可
  `read` 的完整 `artifact://<conversation>/<task>/<attempt>/result` 引用。`[execution] model_result_bytes`
  只影响之后落的结果；当前 Session 的 `tool-output/` 与 `artifacts/` 是只读根。衰减写成一条
  `komo.decay` entry，只带 `edits`（`replace` 成 `data.decayed` 的短视图），回放按 edits 选视图；
  decay 只改模型视图，不改完整 blob，换不换由缓存账决定（`compaction::decide`），前缀默认只追加。
- **The release convention is one string in three places** (§13.6; the macOS desktop packages `Komo-*` + `latest-mac.yml` ride the same tag but never match `komo-*.tar.gz`): the repo
  name, `komo-<os>-<arch>.tar.gz`, and `SHA256SUMS` appear in
  `.github/workflows/release.yml`, `scripts/install.sh`, and
  `crates/komo/src/update.rs` — change one, change all three. The archive contains only `komo` and the web shell directory `web/`. The tag must
  equal `[workspace.package].version`, or `komo update` refuses the package.
- **Config hot-reloads** (§3): one `Arc<ConfigSnapshot>` swapped atomically;
  readers read the current snapshot per use (every phase resolves Agent/model by
  name; an already-started `request` keeps the model/effort frozen in its checkpoint). An invalid file is never installed. A short list of keys
  is start-only and is *reported* as such, never ignored.
- **Two databases, two regimes.** `durable.db` (new file, Turso **WAL**, single
  write line): bare `turso` SQL only in `komo-store/src/durable/{schema,write,line,storage}.rs`,
  `PRAGMA synchronous=FULL` per structural commit and `OFF` for explicit progress commits,
  `data_sync_retry=1`, ids are global monotonic numbers minted on the line with a
  persisted high-water mark (never reused; not AUTOINCREMENT), closures never `await`
  models/subprocesses/files/users, a storage error fails the whole line. Schema is a
  `*_TABLE_DDL` constant per table with a byte-parity test; additive after the first
  version. `aux.db` (cron, memory; `deliveries` is a retired table) is still toasty + Turso MVCC: DDL
  before the pool on a plain connection (MVCC DDL persists nothing), writes in a
  transaction inside `with_write_retry`, string UUIDv7 keys, retired columns keep
  being written empty.

## Coding style

- `dyn` at seams (`Arc<dyn Storage>`, `Arc<dyn ModelStream>`, `Vec<Box<dyn Tool>>`), no generic
  executors. `async_trait` for async traits.
- Derive macros: `serde`, `thiserror::Error`, `toasty::Model` (store only),
  `clap::Parser` (bin only). No `strum`, `derive_more`, `bon`.
- Tests beside code in `#[cfg(test)] mod tests`, named by behavior.
  Cross-crate test doubles live behind `komo-kernel`'s `test-support` feature,
  enabled only as a dev-dependency.
- No new dependencies without updating §13.4's dependency table (features
  pinned; `reqwest` rustls-no-provider, `toasty` turso-only, `tokio` per-need).
- `cargo fmt` defaults; small modules, one responsibility; short verb-based
  CLI subcommands.

## Commit & PR style

Short imperative commits (`add ledger coordinator`). PRs: what changed,
commands run, terminal output when CLI behavior changes.

## Repo docs

Each doc opens with its status: current spec, implemented record, partly
implemented, unapproved draft, or superseded.

- Design: `docs/komo_bot.md` (§14 has the acceptance table and the
  "pending verification" list — write verified facts back there).
- Storage and agent loop (the pi-durable commit model): `docs/storage-durable.md`
  (derivation, deviations, progress), `docs/storage-durable-d5.md` (gateway wiring) and
  `docs/session-tree.md` are implemented records; `docs/storage-durable-perf.md`
  (P1, §3 SSE backfill, §5, §6, §7 implemented; §4 pending — see its §11) and
  `docs/session-optimization.md` (Gateway session read/write path; progress in its §0)
  are partly implemented. `docs/background-tasks.md`, `docs/monitor.md` (background jobs; the standalone monitor in it is gone, docs/slim.md §5),
  `docs/codemode.md` and `docs/codemode-bash.md` describe the pieces on top of it
  (including implemented nested bash calls and live slots).
- Tools: `docs/mcp.md` (MCP servers, codemode exposure) and `docs/confirm.md`
  (trigger-started Runs are refused `outward` tools until the owner answers) are current specs.
- Agent layer: `docs/bot.md` and `docs/agent.md` record the implemented
  `komo-agent` refactor; code comments cite their sections, but their
  descriptions of the old Gateway code (`segment.rs`, `prepare_segment`) are stale.
- Memory: `docs/memory.md` — **superseded for the built-in store** (removed in lean stage 5; Hindsight is the
  only backend, `docs/lean.md` §5); kept for the history and for the Hindsight appendix G.
  Items (formerly goals/areas) live in `komo-items`.
- Observability: `docs/observability.md` — OpenTelemetry traces/metrics, logs,
  operator views. Telemetry is never a source of truth; nothing reads it back.
  The first version is live; the 2026-10-26 rewrite for the new store is not.
- Slimming: `docs/slim.md` — implemented (2026-12): Item / Automation / Worker split, no standalone Monitor
  (`komo bg` manages background jobs, conditional waits are `automation --precheck --once`), reliability
  fixes. **Where it conflicts with `docs/goals.md`, `docs/monitor.md`, `docs/lean.md`, `docs/redesign*.md`, it wins.**
- Items: `docs/slim.md` §6 — one Item kind with six statuses (planned / in_progress / waiting /
  needs_you / done / canceled), links instead of triggers, schedules owned by Automation. `docs/goals.md`
  is the superseded goal/area spec (kept because code comments cite it).
- Channels: **deleted 2026-11-13** (`docs/redesign.md` P17). `docs/archive/channel-plugins.md` is the
  historical record of the removed plugin design; no chat channel, group or proactive delivery exists.
- Web client: `docs/web.md` — behavior spec of the web client in `apps/client/`
  (TanStack Start SPA served by the Gateway; dev: `pnpm --filter @komo/client dev`),
  what it reads from the Gateway, and the Gateway gaps found. The W0 prototype
  (`apps/web`, `serve.mjs`) was deleted in C1. Visual tokens are summarized in `DESIGN.md`.
- Clients: `docs/clients.md` — plan to rebuild the web client on TanStack
  Start (SPA mode, served by the Gateway) and extend it to macOS (Electron) and
  phones (PWA, then Capacitor); C0–C2 implemented, C3–C4 not; supersedes roadmap-muse §4.4.
- Redesign: `docs/redesign.md` — approved 2026-11-13, in progress: the operator sees only conversations
  (one main chat plus optional side chats), items (schedules belong to Automation, docs/slim.md) and memory; no Router,
  no chat channels (deleted), no groups; komo runs as a remote single-user service with OIDC login and a separately
  deployed web client. **Where it conflicts with the docs below, it wins** until they are rewritten.
- Tasks: `docs/tasks.md` — make tasks, not sessions, the unit the operator sees
  (one home conversation plus a task list; trims the session-tree surface);
  draft, not approved. Its §4 (Router - Worker) is superseded by `docs/redesign.md`; the Router
  was deleted 2026-11-13 — the main session is an ordinary session that runs the model.
- Direction: `docs/roadmap-muse.md` — gaps and phases toward a Muse-style
  proactive personal agent (PARA-style goals and areas, proactivity,
  outward-action confirmation);
  draft, not approved. Approved pieces move into the specs above.
- Superseded: `docs/komo_observation.md` (stays in place because tests cite it)
  and `docs/archive/` (`mcp-codemode.md`; `handoff.md`, a model-initiated reset that keeps
  the run going — never implemented, in a task model it is just dispatching a new task). Move a superseded design into
  `docs/archive/` unless code still cites its path.
- Work plan: `.scratch/komo-v08-rewrite/PLAN.md`, progress in `STATUS.md`.
