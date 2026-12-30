//! 全部 trait（§13.5）。
//!
//! 一个 trait 只在两种情况下存在：**有第二个实现**（生产之外还有测试替身，或有多个
//! 后端），或**要做编译防火墙**（上层依赖 trait 就够，不需要看到 toasty / reqwest /
//! axum 类型）。其余组件是具体类型，直接构造、直接测；不为"以后可能换"预留 trait。
//!
//! 不是 trait 的东西，记在这里免得有人再造一个：`ToolExecutor`、
//! `SkillRegistry`、`Dispatcher`、`CronScheduler` —— 各只有一个实现，依赖下面这些 trait 就可测。**也没有 `Policy`**：
//! 2026-10-11 起 komo 不再在执行前做判决（§7）——模型要的就执行，唯一的硬限制是
//! `write` / `edit` 在 `prepare` 里拒绝写 komo 自己的状态，那是工具的事，不是一个接缝。
//!
//! 接缝上一律 `Arc<dyn Trait>` / `Box<dyn Trait>`，异步 trait 用 `async_trait`——对象
//! 安全，一次堆分配相对模型往返可忽略。

use async_trait::async_trait;
use jiff::Timestamp;

use crate::cron::{
    CronFiring, CronJob, FiringStatus, JobStatus, ScheduleSeen, ZoneError, ZoneResolution,
};
use crate::events::Event;
use crate::types::ids::{CronJobId, ItemId, SessionId};
use crate::types::item::{Item, ItemEvent};
use crate::types::model::TokenUsage;
use crate::types::plan::{ExecutionPlan, Replay};
use crate::types::refs::{
    AttemptRef, ImageRef, InterruptedOutput, OutputRef, PublishedOutput, ToolResultBody,
    VerifiedOutput,
};
use crate::types::suggestion::{Suggestion, SuggestionStatus};
use crate::types::tool::{
    CancelToken, ToolContext, ToolDefinition, ToolError, ToolExposure, ToolNamespace, ToolOutput,
};
use crate::types::turn::{LlmError, Round, RoundInput, TurnRequest};

// ---------------------------------------------------------------- 错误

/// 存储层失败。
///
/// 它比"IO 出错了"宽一点：store 的 `with_write_retry` 闭包只有这一条错误通道
/// （§8.2），而闭包里跑的正是那些要报**领域性**失败的事务——比如预期 revision
/// 不符。没有对应的变体，那些失败只能塞进 `Other(String)` 再靠字符串
/// 前缀在上层认回来，而字符串前缀不是类型。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    #[error("找不到 {what}")]
    NotFound { what: String },
    /// 引用的正文缺失或哈希不符。**返回它，不返回内容。**
    #[error("引用损坏：{0}")]
    Corrupt(String),
    /// 预期 revision / 版本不符。与 [`RepoError::VersionConflict`] 一一对应。
    #[error("版本冲突：预期 {expected}，当前 {actual}")]
    VersionConflict { expected: u32, actual: u32 },
    #[error("IO 失败：{0}")]
    Io(String),
    #[error("写入争用，重试超限")]
    Contended,
    #[error("{0}")]
    Other(String),
}

/// 仓储失败。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RepoError {
    #[error("找不到 {what}")]
    NotFound { what: String },
    /// 预期 revision / 版本不符。
    #[error("版本冲突：预期 {expected}，当前 {actual}")]
    VersionConflict { expected: u32, actual: u32 },
    #[error("写入争用，重试超限")]
    Contended,
    #[error("{0}")]
    Other(String),
}

/// store 的事务错误通道抬到仓储接口上。
///
/// 领域性变体**逐个对上**，不经字符串；其余的按语义收进最接近的那个。
impl From<StoreError> for RepoError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::NotFound { what } => RepoError::NotFound { what },
            StoreError::VersionConflict { expected, actual } => {
                RepoError::VersionConflict { expected, actual }
            }
            StoreError::Contended => RepoError::Contended,
            StoreError::Corrupt(message) => RepoError::Other(format!("引用损坏：{message}")),
            StoreError::Io(message) => RepoError::Other(format!("IO 失败：{message}")),
            StoreError::Other(message) => RepoError::Other(message),
        }
    }
}

/// Gateway 动作的失败。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GatewayError {
    #[error("未认证")]
    Unauthorized,
    #[error("找不到 {what}")]
    NotFound { what: String },
    #[error("请求不合法：{0}")]
    InvalidRequest(String),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Repo(#[from] RepoError),
    #[error("{0}")]
    Internal(String),
}

/// 停机信号。kernel 不依赖 tokio，所以它就是一个可查询的标志。
pub type Shutdown = CancelToken;

// ---------------------------------------------------------------- 输出存储

/// 子进程 stdout / stderr 的流式落盘。`bash` 的测试需要替身。
#[async_trait]
pub trait ToolOutputStore: Send + Sync {
    /// 为一次尝试打开流式写入器（stdout / stderr 写 `.partial`）。
    async fn begin(&self, attempt: &AttemptRef) -> Result<Box<dyn OutputWriter>, StoreError>;

    /// 收齐后同步、原子写 `output.json`，返回带路径、大小、哈希的引用。
    async fn publish(
        &self,
        writer: Box<dyn OutputWriter>,
        result: ToolResultBody,
    ) -> Result<PublishedOutput, StoreError>;

    /// 按引用读取并校验哈希；不匹配返回 [`StoreError::Corrupt`]，**不返回内容**。
    async fn open(&self, output: &OutputRef) -> Result<VerifiedOutput, StoreError>;

    /// 按引用读回一张结果图片并校验大小与哈希；不匹配返回 [`StoreError::Corrupt`]。
    /// 默认不支持：没有图片的替身不用管它。
    async fn open_image(&self, image: &ImageRef) -> Result<Vec<u8>, StoreError> {
        Err(StoreError::Other(format!(
            "这个输出存储不存图片：{}",
            image.content.path
        )))
    }

    /// 一次被打断的尝试留下的部分输出，各取末尾至多 `tail_bytes`（§8.6）。没有留下就是
    /// [`InterruptedOutput::default`]。只读：接管它的是之后对同一尝试的 [`Self::begin`]。
    async fn interrupted(
        &self,
        attempt: &AttemptRef,
        tail_bytes: usize,
    ) -> Result<InterruptedOutput, StoreError>;

    /// 这次尝试盘上有没有一份**完整**的输出：`output.json` 在，身份（Session / run / call /
    /// attempt）与这个 [`AttemptRef`] 对得上，stdout / stderr 的引用也对得上（§5 恢复表
    /// "盘上有身份齐全、哈希对得上的 output.json"）。有就返回发布时那份 [`PublishedOutput`]，
    /// 调用方据此补提交结果、复用原输出，不重做。没有（或对不上）就是 `None`——`.partial`
    /// 不算完成。默认不支持：没有落盘的替身不用管它。
    async fn find_published(
        &self,
        _attempt: &AttemptRef,
    ) -> Result<Option<PublishedOutput>, StoreError> {
        Ok(None)
    }
}

/// 工具起了一个子进程：身份足够事后判断"还是不是那个进程"（pid 会被复用，所以带上起来的
/// 时刻；`docs/storage-durable.md` §5 的 `probe` 阶段读它）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChildStarted {
    pub pid: u32,
    /// 进程组（取消时终止的是它）。
    pub pgid: u32,
    /// 起来的时刻（Unix 毫秒，真实时钟）。
    pub started_at_ms: i64,
}

/// 一次尝试的流式写入器。
#[async_trait]
pub trait OutputWriter: Send + Sync {
    async fn write_stdout(&mut self, chunk: &[u8]) -> Result<(), StoreError>;
    async fn write_stderr(&mut self, chunk: &[u8]) -> Result<(), StoreError>;
    /// 把一张结果图片写进这次尝试的输出目录（同步落盘），返回它的引用。执行器在发布前调。
    /// 默认不支持。
    async fn write_image(&mut self, mime: &str, _bytes: &[u8]) -> Result<ImageRef, StoreError> {
        Err(StoreError::Other(format!("这个写入器不存图片（{mime}）")))
    }
    /// 这次尝试的身份。
    fn attempt(&self) -> &AttemptRef;
    /// 到目前为止写了多少字节——输出长度预算按它判。
    fn bytes_written(&self) -> u64;
    /// 工具刚起了一个子进程。默认什么都不做；新存储的工具任务借它把子进程身份写进
    /// `komo.live.tools[].pid`，重启后据此进 `probe` 阶段。
    fn child_started(&mut self, _child: ChildStarted) {}
}

// ---------------------------------------------------------------- Cron

/// 调度器 + Gateway API 共用：**目标上的定时配置与运行状态**（`docs/redesign.md` P8）。
///
/// 一个 [`CronJob`] 就是一个带定时的目标：`id` 是目标 id，`name` 是目标标题。生产实现
/// （`komo-store`）读写 `matters` 表里的定时列；改它们不升目标的 `revision`（版本号只管
/// 内容修改，网页编辑目标才不会因为一次定时运行而冲突）。
/// 幂等创建一条重复 automation 的结果。
#[derive(Debug, Clone, PartialEq)]
pub enum CronCreateOutcome {
    /// 新建的。
    Created(CronJob),
    /// 同 `request_key` 同内容：返回已有的那条，没有再建。
    Deduplicated(CronJob),
    /// 同 `request_key` 但内容不同（调用方应拒绝为 `RequestKeyConflict`）。
    Conflict,
}

#[async_trait]
pub trait CronRepo: Send + Sync {
    async fn list(&self) -> Result<Vec<CronJob>, RepoError>;

    async fn get(&self, id: &CronJobId) -> Result<Option<CronJob>, RepoError>;

    /// 设置或整体替换一个目标的定时。**定时版本递增**（目标必须已存在）。
    async fn put(&self, job: CronJob) -> Result<CronJob, RepoError>;

    /// 按持久化幂等请求键查已有 automation：没见过答 `None`；哈希一致答
    /// `Some(CronCreateOutcome::Deduplicated(..))`；哈希不同答 `Some(CronCreateOutcome::Conflict)`。
    async fn lookup_request_key(
        &self,
        request_key: &str,
        request_hash: &str,
    ) -> Result<Option<CronCreateOutcome>, RepoError>;

    /// 在单个写事务里按 `request_key` 幂等创建一条重复 automation。
    async fn create_idempotent(
        &self,
        job: CronJob,
        request_key: &str,
        request_hash: &str,
    ) -> Result<CronCreateOutcome, RepoError>;

    /// 只写调度状态：下一个槽位、生命周期、触发层面的错误。
    ///
    /// **它不递增版本**，这是它与 [`CronRepo::put`] 的全部区别，也是它存在的全部理由：
    /// 推进槽位不是定义变更。走 `put` 的话每次触发都会让版本 +1，而版本回答的是"Job
    /// 定义改没改过"（§10）——每次触发都 +1，这个数就什么都说明不了。
    async fn advance(
        &self,
        id: &CronJobId,
        next_run_at: Option<Timestamp>,
        status: JobStatus,
        last_error: Option<String>,
    ) -> Result<(), RepoError>;

    /// 调度器推进槽位：同 [`CronRepo::advance`]，但只在库里的调度状态仍是 `seen`（触发前读到的
    /// 版本、启停、下一个槽位）时才写，写了答 `true`。
    ///
    /// 触发会等目标跑完（命令型 Job 等命令结束），这段时间里操作者可能暂停、改时间或改定义；
    /// 那些修改接口已经答了成功，拿触发前的快照写回会把它们悄悄撤掉（`docs/redesign.md` P8）。
    /// 对不上就不写，答 `false`：操作者那次写入时已经按自己的状态算好了下一个槽位。
    async fn advance_from(
        &self,
        id: &CronJobId,
        seen: ScheduleSeen,
        next_run_at: Option<Timestamp>,
        status: JobStatus,
        last_error: Option<String>,
    ) -> Result<bool, RepoError>;

    /// 去掉一个定时（它关联的事项与触发历史保留）；本来就没有答 `false`。
    async fn remove(&self, id: &CronJobId) -> Result<bool, RepoError>;

    /// 关联到这个事项的定时（可能不止一个）。
    async fn for_item(&self, item: &ItemId) -> Result<Vec<CronJob>, RepoError> {
        Ok(self
            .list()
            .await?
            .into_iter()
            .filter(|job| job.item.as_ref() == Some(item))
            .collect())
    }

    /// 到期的 Job：只含目标还在追踪（进行中 / 等待中）、定时启用的。
    async fn due(&self, now: Timestamp) -> Result<Vec<CronJob>, RepoError>;

    /// 插入一条触发记录并占住它。唯一键是 `job_id + scheduled_at`，**已经存在就返回
    /// `false`**——同一计划时间不重复创建运行（§10）。
    async fn claim_firing(&self, firing: CronFiring) -> Result<bool, RepoError>;

    /// 给一条**已经存在**的触发记录补字段：它产生的 Session / Run，或它最终的状态。
    ///
    /// 与 [`CronRepo::claim_firing`] 分开是因为两件事不同：claim 回答"这一槽归谁"，
    /// 它回答"那一槽后来怎么样了"。用 claim 兼做更新，就得靠它返回 `false` 来表示
    /// "行已在、字段已补"，而那个 `false` 同时还是"别人抢走了"的意思——两个相反的结论
    /// 一个返回值（§10「更新本次触发状态」）。
    ///
    /// 行不在时答 `false`，不是错误：一次手动 run 本来就没有触发记录。
    async fn update_firing(&self, firing: CronFiring) -> Result<bool, RepoError>;

    async fn firings(&self, id: &CronJobId, limit: u32) -> Result<Vec<CronFiring>, RepoError>;

    /// 还没结束的触发记录（`queued` / `waiting`），不限条数。
    ///
    /// 重叠判定用它，不能用"最近 N 条"：上一次卡住时，每一槽的 `skipped` 也占一条历史，
    /// 攒够 N 条就把那次真正没跑完的挤出窗口，判成"没有未结束的"而重复触发。
    async fn unfinished_firings(&self, id: &CronJobId) -> Result<Vec<CronFiring>, RepoError> {
        Ok(self
            .firings(id, u32::MAX)
            .await?
            .into_iter()
            .filter(|firing| matches!(firing.status, FiringStatus::Queued | FiringStatus::Waiting))
            .collect())
    }

    /// 一页触发记录（新的在前）：只要计划时间**早于** `before` 的（不给 = 从最新的起），至多 `limit` 条。
    /// 运行历史的分页用它；游标就是上一页最后一条的 `scheduled_at`（同一目标的计划时间唯一）。
    async fn firings_page(
        &self,
        id: &CronJobId,
        before: Option<Timestamp>,
        limit: u32,
    ) -> Result<Vec<CronFiring>, RepoError> {
        // 默认实现整张读出来再切：存储本来就是整目标读出来排序的（见 `TursoCronRepo::firings`）。
        Ok(self
            .firings(id, u32::MAX)
            .await?
            .into_iter()
            .filter(|firing| before.is_none_or(|before| firing.scheduled_at < before))
            .take(limit as usize)
            .collect())
    }
}

// ---------------------------------------------------------------- Session 事件

/// 一个 Session 的事件从哪里来。
///
/// 目标的承诺类操作要这个会话里的用户原话作证据（gateway 的 `item`），记忆的 retain 泵要它渲染窗口：
/// 都只**读**。生产实现是 runtime 的 `DurableSessionEvents`（按 conversation 读 entry 再投影成旧事件
/// 词汇），测试给一个装好事件的表。
#[async_trait]
pub trait SessionEvents: Send + Sync {
    async fn events_of(&self, session: &SessionId) -> Result<Vec<Event>, StoreError>;
}

// ---------------------------------------------------------------- 目标与领域

/// Item（`docs/slim.md` §6）的读写。状态怎么走在
/// [`crate::types::item::transition`]，这里只管存取与版本。
#[async_trait]
pub trait ItemRepo: Send + Sync {
    async fn get(&self, id: &ItemId) -> Result<Option<Item>, RepoError>;

    /// 按创建先后（id）列出。`include_closed = false` 只给未结案的。
    async fn list(&self, include_closed: bool) -> Result<Vec<Item>, RepoError>;

    /// `expected_revision = None`：新建（id 已在就报错）。`Some(n)`：库里那一行的
    /// revision 必须是 `n`，否则 [`RepoError::VersionConflict`]，什么都不写；对上了就
    /// 整行换成 `matter`（revision 由调用方算好）。
    async fn put(&self, item: Item, expected_revision: Option<u32>) -> Result<Item, RepoError>;

    /// 目标绑定的支线对话（会话 id，`docs/redesign.md` P22）；没绑定是 `None`，事项不存在
    /// [`RepoError::NotFound`]。只是记下的 id：那段会话还活不活着由调用方看。
    async fn chat(&self, id: &ItemId) -> Result<Option<String>, RepoError>;

    /// 全部绑定：`(事项 id, 会话 id)`，按事项 id 排。
    async fn chats(&self) -> Result<Vec<(ItemId, String)>, RepoError>;

    /// 记下 / 清掉（`None`）绑定。**不升事项的版本**：绑定不进注入行，网页上绑一段支线不该让正在编辑
    /// 的人撞上版本冲突（同定时那几列）。事项不存在 [`RepoError::NotFound`]。
    async fn set_chat(&self, id: &ItemId, chat: Option<String>) -> Result<(), RepoError>;

    /// 换负责人（`docs/redesign-bots.md` §4）：某个 bot 的 id，`None` = 用户。同 [`Self::set_chat`]，**不升版**。
    /// 事项不存在 [`RepoError::NotFound`]。
    async fn set_assignee(&self, id: &ItemId, assignee: Option<String>) -> Result<(), RepoError>;

    /// 事项的历史（建出、换状态），按发生先后。只有 [`Self::put`] 写；加历史之前的存量没有，读的人自己由
    /// `created_at` / `closed_at` 补。默认空：不记历史的实现照旧能用。
    async fn events(&self, id: &ItemId) -> Result<Vec<ItemEvent>, RepoError> {
        let _ = id;
        Ok(Vec::new())
    }
}

// ---------------------------------------------------------------- 模型

/// 主模型；loop 测试用脚本化回合。
#[async_trait]
pub trait LlmClient: Send + Sync {
    /// 一次 Run 的一个执行段。工具 Schema、系统提示、记忆注入在这里装配一次。
    async fn begin_turn(&self, req: TurnRequest) -> Result<Box<dyn TurnDriver>, LlmError>;
}

#[async_trait]
pub trait TurnDriver: Send {
    /// 一次完整的 provider 往返。`First` 是首轮；`ToolResults` 按 `call_id` 回传上一轮
    /// 结果，`revised` 按 `provider_call_id` 就地换掉更早结果的正文。
    async fn next(&mut self, input: RoundInput) -> Result<Round, LlmError>;

    fn usage(&self) -> TokenUsage;
}

// ---------------------------------------------------------------- 工具

/// 六个基础工具（§4）。executor 只认这个 trait。
#[async_trait]
pub trait Tool: Send + Sync {
    fn definition(&self) -> ToolDefinition;

    /// `tool://<名字>/doc` 给的长说明（照 omp：description 保持精简，细节按需读）。默认没有，
    /// 那时 `tool://<名字>/doc` 就是 description。
    fn doc(&self) -> Option<String> {
        None
    }

    /// 解析参数、检查元信息、生成执行计划。**不能通过导入未知 Python 模块、运行命令
    /// 等方式提前执行代码**——计划先落盘（`tool.planned`），副作用才能发生（§8.5）。
    ///
    /// 唯一的硬限制也在这里：`write` / `edit` 拒绝目标落在 komo 自己的状态里，返回
    /// [`ToolError::Denied`]（§7、§8.10）。
    async fn prepare(
        &self,
        args: serde_json::Value,
        ctx: &ToolContext,
    ) -> Result<ExecutionPlan, ToolError>;

    /// 真正执行。`plan` 按值交进来：executor 在 [`Ledger::start_call`] 返回之后才调它
    /// （§8.5）。
    ///
    /// `sink` 是本次尝试的流式写入器，**借用**：工具把子进程的 stdout / stderr 流进去，
    /// 但关不掉也发布不了——executor 在返回后收回所有权去 `ToolOutputStore::publish`，
    /// "先持久化输出、再追加 `tool.result`"那一步不在工具手里（§8.5）。`read` / `write` /
    /// `edit` 不产生流式输出，忽略它即可。
    async fn execute(
        &self,
        plan: ExecutionPlan,
        ctx: &ToolContext,
        sink: &mut dyn OutputWriter,
    ) -> Result<ToolOutput, ToolError>;

    /// §8.6：这个工具**现在**声明的重放策略。重启后一次 started 而没有结果的调用，
    /// 只有计划里记下的与这里的都是 [`Replay::Safe`] 才带原计划重跑；否则中断结果交给
    /// 模型。默认 `Unsafe`：只有重跑一遍确实无害的工具（读、搜索）才覆盖它。
    fn replay(&self) -> Replay {
        Replay::Unsafe
    }

    /// 同一轮里这一次调用能不能与相邻的只读调用同时在飞（§6）。分组在建任务之前、`prepare` 之前
    /// 就要定，所以只能看工具名与模型给的原始参数。默认跟随 [`Tool::replay`]：整个工具要么只读要么
    /// 不是。只有一个工具里同时有读动作与写动作（`komo`）才覆盖它——那时 `replay` 声明 `Safe`
    /// 只为让读动作的计划（`SafeReread`）能被重跑，写动作要靠这里留在顺序组里。
    fn parallel_for(&self, _args: &serde_json::Value) -> bool {
        self.replay() == Replay::Safe
    }

    /// 模型怎么够到它（`docs/mcp.md` §3）：直接声明，还是只在 codemode 脚本里调。默认直接
    /// 声明；只改 schema 给不给模型，不改能力面——codemode 里的那些照样要在能力面里。
    fn exposure(&self) -> ToolExposure {
        ToolExposure::Direct
    }

    /// 它属于哪一组（一台 MCP 服务器）。脚本里的 `describe_namespace` 与系统提示的服务器
    /// 段按它列。
    fn namespace(&self) -> Option<ToolNamespace> {
        None
    }

    /// 这个工具会不会替用户对外做事（发消息、提单、改线上配置，`docs/confirm.md`）。无人值守
    /// 的 Run 调对外工具要先等操作者确认。默认 `false`：现有内置工具都不对外，bash 也不在内。
    fn outward(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------- 后台作业

/// 后台作业（`tools.task`，`docs/slim.md` §5）操作的失败。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JobError {
    /// 起不来、记不上、停不掉。
    #[error("{0}")]
    Failed(String),
    /// 停了（TERM → KILL）但到点进程还没收场：登记不能写成已停，否则「已停」时进程组还在跑。
    #[error("{0}")]
    StillRunning(String),
}

#[async_trait]
pub trait SuggestionRepo: Send + Sync {
    async fn add(
        &self,
        request_key: &str,
        agent: &str,
        run_id: &str,
        title: &str,
        why: &str,
        ask: &str,
        link: Option<&str>,
        item: Option<&str>,
        max_per_run: usize,
        now: Timestamp,
    ) -> Result<SuggestionAddOutcome, RepoError>;

    async fn list(&self, agent: Option<&str>, all: bool) -> Result<Vec<Suggestion>, RepoError>;

    async fn get(&self, id_or_handle: &str) -> Result<Option<Suggestion>, RepoError>;

    async fn decide(
        &self,
        id_or_handle: &str,
        status: SuggestionStatus,
        now: Timestamp,
    ) -> Result<Suggestion, RepoError>;
}

/// bot 文档（`docs/memory-redesign.md` §4）：一次保存整份写、留一版修订，多份文档同一个事务。
#[async_trait]
pub trait BotDocRepo: Send + Sync {
    /// 全部文档（Gateway 启动时装进缓存）。
    async fn all(&self) -> Result<Vec<crate::types::bot_doc::BotDoc>, RepoError>;

    /// 一次保存：每份写入各升一个 revision、各记一版修订，全成或全不成。任何一份的
    /// `expected` 不符就 [`RepoError::VersionConflict`]，什么都不写。内容没变的那份跳过。
    async fn save(
        &self,
        writes: Vec<crate::types::bot_doc::DocWrite>,
        change: crate::types::bot_doc::DocChange,
        now: Timestamp,
    ) -> Result<Vec<crate::types::bot_doc::BotDoc>, RepoError>;

    /// 一份文档的修订，新的在前；`limit` 封顶。
    async fn revisions(
        &self,
        key: &crate::types::bot_doc::DocKey,
        limit: usize,
    ) -> Result<Vec<crate::types::bot_doc::DocRevision>, RepoError>;

    /// 一份文档的第 `revision` 版；没有就是 `None`。
    async fn revision(
        &self,
        key: &crate::types::bot_doc::DocKey,
        revision: u32,
    ) -> Result<Option<crate::types::bot_doc::DocRevision>, RepoError>;

    /// 某个会话里存的全部修订（各带上一版正文），按存的先后排。
    async fn session_revisions(
        &self,
        session: &str,
    ) -> Result<Vec<crate::types::bot_doc::SessionDocRevision>, RepoError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SuggestionAddOutcome {
    Created(Suggestion),
    Deduplicated(Suggestion),
    RunLimitReached { count: usize },
}

// ---------------------------------------------------------------- 时钟与时区

/// Cron 到期、`valid_until`、重试退避全部依赖时间，所以它必须可拨。
/// **kernel 里没有第二个读时钟的地方。**
pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

/// IANA 时区名 → 偏移。
///
/// 这是 kernel 唯一的"外部世界知识"缺口：「Asia/Shanghai 在 2026-03-29 02:30 是几点」
/// 要查 tzdb。kernel 不查 tzdb（它是一份随操作系统更新的数据，属于运行环境而不是领域），
/// 所以这里留一个 port：生产实现在 runtime（jiff 读系统 zoneinfo 或自带的 tzdb），kernel 自带
/// [`FixedOffsetZone`](crate::cron::FixedOffsetZone) 作为 UTC 与"无 tzdb"时的明确降级，
/// test_support 里有一个可编脚本的假实现用来测夏令时的两条规则。
///
/// 两个方向都要：`resolve` 是**本地民用时间 → 瞬时**（可能零个、一个或两个），
/// `offset_at` 是**瞬时 → 本地偏移**。cron 的搜索两头都走——它在绝对时间线上推进，又
/// 要按墙上时间匹配表达式。
pub trait ZoneResolver: Send + Sync {
    /// 这个本地民用时间在这个区里对应哪些瞬时。
    ///
    /// 返回 [`ZoneResolution::Ambiguous`] 时**先早后晚**（较早的那个瞬时偏移更大）。
    fn resolve(
        &self,
        zone: &str,
        local: jiff::civil::DateTime,
    ) -> Result<ZoneResolution, ZoneError>;

    /// 这个瞬时在这个区里的偏移。
    fn offset_at(&self, zone: &str, instant: Timestamp) -> Result<jiff::tz::Offset, ZoneError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 接缝上一律 `Arc<dyn Trait>` / `Box<dyn Trait>`，所以每个 trait 都必须对象安全。
    #[test]
    fn every_seam_trait_is_object_safe() {
        fn assert_object_safe<T: ?Sized>() {}
        assert_object_safe::<dyn ToolOutputStore>();
        assert_object_safe::<dyn OutputWriter>();
        assert_object_safe::<dyn CronRepo>();
        assert_object_safe::<dyn ItemRepo>();
        assert_object_safe::<dyn SuggestionRepo>();
        assert_object_safe::<dyn BotDocRepo>();
        assert_object_safe::<dyn LlmClient>();
        assert_object_safe::<dyn TurnDriver>();
        assert_object_safe::<dyn Tool>();
        assert_object_safe::<dyn Clock>();
        assert_object_safe::<dyn ZoneResolver>();
    }

    #[test]
    fn the_domain_store_errors_map_across_one_for_one() {
        assert_eq!(
            RepoError::from(StoreError::VersionConflict {
                expected: 3,
                actual: 4
            }),
            RepoError::VersionConflict {
                expected: 3,
                actual: 4
            },
            "预期 revision 不符不该在跨层时退化成一句字符串"
        );
        assert_eq!(
            RepoError::from(StoreError::NotFound {
                what: "run x".into()
            }),
            RepoError::NotFound {
                what: "run x".into()
            }
        );
        assert_eq!(RepoError::from(StoreError::Contended), RepoError::Contended);
        // 其余的收进 Other，但把原来的类别留在文本里。
        assert!(matches!(
            RepoError::from(StoreError::Corrupt("哈希不符".into())),
            RepoError::Other(message) if message.contains("引用损坏")
        ));
    }
}
