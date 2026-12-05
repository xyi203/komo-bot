//! Turso 连接、写重试与 schema 演进（§8.2）。
//!
//! 三条来自 spike 实测（`.scratch/komo-v08-rewrite/spikes/store.md`）的硬规则，违反就
//! 是并发 bug：
//!
//! 1. **每个写操作、包括只有一条语句的，都放进 `db.transaction()`，再整个包进
//!    [`Db::with_write_retry`]。** toasty 只在显式事务上发 `BEGIN CONCURRENT`；
//!    autocommit 单语句走普通写事务，而驱动不设 `busy_timeout`——实测 4 个写入器并发写
//!    200 行不同主键，autocommit 只成 6 次，包进事务 200 次全成。
//! 2. 重试条件是 [`toasty::Error::is_serialization_failure`]，**不匹配字符串**。闭包只
//!    依赖入参与事务内读到的状态，里面不 `await` 模型、子进程、文件同步或用户；回滚后
//!    干净重跑，绝不双重应用。重试超限报 [`StoreError::Contended`]。
//! 3. 连接建立时 `PRAGMA data_sync_retry = 1`：Turso 默认 `false`，此时 fsync **出错是
//!    `panic!` 而不是返回 `Err`**（`turso_core` 的 `storage/pager.rs:4330`）。
//!
//! raw SQL 只走 `toasty::sql::{statement, query}`，**没有第二个 `turso::Database`
//! 句柄**；raw SQL 只出现在三个模块：这里（schema / 连接）、
//! [`crate::repos::queue`]（§8.7 的四条领取语句）和 [`crate::repos::memory`]
//! （关键词臂的 `instr`）。
//!
//! 唯一的例外是[建池之前的 schema 迁移](migrate_file)：它**必须**用一条普通（非 MVCC）
//! turso 连接，因为 MVCC 下 DDL 不落盘（实测 2026-09-20）。那条连接在池铺开之前就已经关了，
//! 与池不并存——所以"只有一个句柄"这条纪律在并发意义上仍然成立。

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use jiff::Timestamp;
use komo_kernel::traits::StoreError;
use toasty::Executor;
use toasty_driver_turso::Turso;

use crate::models;

/// 一个借用了执行器的异步块。
///
/// 闭包写成 `|tx| Box::pin(async move { … })`：`async` 闭包还不能在 trait 约束里表达
/// 一个借用了参数的返回 future，装箱是现在唯一写得出来的形状。
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 写重试的退避参数。
///
/// spike 没有标定过它：4 个竞争者下走事务的失败率约 66%，收敛是确定的，具体档位要压测。
/// 这里给一组保守默认——指数退避，上限 `max_delay`——并留出旋钮。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryConfig {
    /// 首次冲突后的等待。
    pub base_delay: Duration,
    pub max_delay: Duration,
    /// 除首次外还能重试几次。超限报 [`StoreError::Contended`]。
    pub max_retries: u32,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            base_delay: Duration::from_millis(2),
            max_delay: Duration::from_millis(200),
            max_retries: 12,
        }
    }
}

impl RetryConfig {
    fn delay_for(&self, attempt: u32) -> Duration {
        let shift = attempt.min(16);
        let scaled = self
            .base_delay
            .saturating_mul(1u32.checked_shl(shift).unwrap_or(u32::MAX));
        scaled.min(self.max_delay)
    }
}

/// 打开数据库的选项。
#[derive(Debug, Clone)]
pub struct DbOptions {
    pub retry: RetryConfig,
    /// 连接池大小。**每个池槽都要单独设 `data_sync_retry`**（那是每连接状态），所以
    /// 这个数在打开时就要知道。
    pub pool_size: usize,
}

impl Default for DbOptions {
    fn default() -> Self {
        Self {
            retry: RetryConfig::default(),
            pool_size: 8,
        }
    }
}

/// aux.db 的句柄。
///
/// Turso 对 db 文件持**进程独占锁**，所以进程里只有一个 `Db`，而 Gateway 是唯一打开它
/// 的进程（§8.2、§3）。克隆很便宜——内部共享同一个连接池。
#[derive(Debug, Clone)]
pub struct Db {
    inner: toasty::Db,
    path: Option<PathBuf>,
    retry: RetryConfig,
}

impl Db {
    /// 打开 `path` 上的 aux.db。
    pub async fn connect(path: impl AsRef<Path>) -> Result<Db, StoreError> {
        Db::connect_with(path, DbOptions::default()).await
    }

    /// 打开 `path`，带选项。
    ///
    /// **新文件让 toasty 建表**（`push_schema` 只对新文件执行，且不幂等，§8.2）；已存在
    /// 的文件走建池**之前**的 [`Db::migrate_file`]：用普通（非 MVCC）连接逐表
    /// `CREATE TABLE IF NOT EXISTS`、逐列 `ALTER TABLE ADD COLUMN`、补建缺失索引——MVCC
    /// 连接上的 DDL 不落盘，所以这一步必须在 `toasty::Db::builder` 之前。建池之后再跑一次
    /// [`Db::ensure_schema`]：它现在只**核对**（文件库缺列就报错）并给内存库补列。
    /// "新建之后 schema 与常量一致"正是 DDL 字节对齐测试所断言的那件事。
    pub async fn connect_with(path: impl AsRef<Path>, opts: DbOptions) -> Result<Db, StoreError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| StoreError::Io(format!("建立 {} 失败：{e}", parent.display())))?;
        }
        let fresh = !path.exists();
        let driver = Turso::file(&path).concurrent_writes();
        let db = Db::build(driver, Some(path), opts, fresh).await?;
        Ok(db)
    }

    /// 打开一个只存在于内存里的库。给测试与"没有数据目录也要能起来"的诊断用。
    pub async fn open_memory() -> Result<Db, StoreError> {
        Db::open_memory_with(DbOptions::default()).await
    }

    /// 在一个临时目录里打开一个库，返回它和那个目录的守卫。
    ///
    /// 目录守卫一被丢弃目录就没了，所以**别让它比 `Db` 先走**。上层 crate 的测试一般
    /// 要的是 [`crate::test_support::TempStore`]，它连 `sessions/` 一起给。
    #[cfg(feature = "test-support")]
    pub async fn open_temp() -> Result<(Db, tempfile::TempDir), StoreError> {
        let dir =
            tempfile::tempdir().map_err(|e| StoreError::Io(format!("建立临时目录失败：{e}")))?;
        let db = Db::connect(dir.path().join("aux.db")).await?;
        Ok((db, dir))
    }

    /// 打开一个内存库，带选项。
    pub async fn open_memory_with(opts: DbOptions) -> Result<Db, StoreError> {
        let driver = Turso::in_memory().concurrent_writes();
        Db::build(driver, None, opts, true).await
    }

    async fn build(
        driver: Turso,
        path: Option<PathBuf>,
        opts: DbOptions,
        fresh: bool,
    ) -> Result<Db, StoreError> {
        // **迁移要在 MVCC 连接建起来之前做完**（[`migrate_file`] 的注释里有实测依据）：
        // DDL 一旦走 MVCC 那条路就会静默丢掉，而补列是升级路径上唯一让旧库能用的事。
        // 新文件不走这条——它交给下面的 `push_schema`。
        if let Some(path) = path.as_ref()
            && !fresh
        {
            Self::migrate_file(path).await?;
        }

        let inner = toasty::Db::builder()
            .models(models::model_set())
            .max_pool_size(opts.pool_size)
            .build(driver)
            .await
            .map_err(map_toasty)?;

        // **顺序要紧**：schema 先做，连接池后铺。
        //
        // MVCC 下 DDL 要求这个库上没有别的连接开着——实测（同一台机器、同一份依赖）：
        // `max_pool_size(1)` 时 `CREATE TABLE` / `CREATE INDEX` / `ALTER TABLE` 全部
        // `Ok`；`max_pool_size(2)` 起就变成 `database is locked`，而且 autocommit、
        // `BEGIN`、`BEGIN CONCURRENT` 三条路都一样（`BEGIN CONCURRENT` 另有一句明确的
        // 「DDL statements require an exclusive transaction」）。deadpool 是**按需**创建
        // 连接的，所以只要在铺开连接之前把 schema 做完，全程就只有一条连接。
        if fresh {
            inner.push_schema().await.map_err(map_toasty)?;
        }
        let db = Db {
            inner,
            path,
            retry: opts.retry,
        };
        db.ensure_schema().await?;

        // 每连接状态：fsync 出错要能报告，而不是把整个进程带走（§8.2）。
        prime_connections(&db.inner, opts.pool_size).await?;
        Ok(db)
    }

    /// aux.db 的路径；内存库没有。
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// 一个可以直接 `exec` 的 toasty 句柄（克隆自同一个池）。
    ///
    /// 只给**读**用。写一律走 [`Db::with_write_retry`]。
    pub fn handle(&self) -> toasty::Db {
        self.inner.clone()
    }

    /// 在**一条**池连接上跑一段只读逻辑。
    ///
    /// 不开事务：读不抢写锁，而 §14 的「长读事务与并发写提交的快照语义」还没核实，开一
    /// 个长读事务正是那条待验证项警告的形状。同一闭包里的多条语句共用一条连接，所以它
    /// 们至少看到同一个连接上的连续状态。
    pub async fn read<T, F>(&self, mut op: F) -> Result<T, StoreError>
    where
        F: for<'a> FnMut(&'a mut dyn Executor) -> BoxFuture<'a, Result<T, StoreError>> + Send,
        T: Send,
    {
        let mut conn = self.inner.connection().await.map_err(map_toasty)?;
        op(&mut conn).await
    }

    /// 在一个 `BEGIN CONCURRENT` 事务里跑一段写逻辑，冲突就整段重跑。
    ///
    /// 闭包可能被调用多次，所以它**只能依赖入参和事务内读到的状态**——回滚后干净重跑，
    /// 绝不双重应用（§8.2）。里面不要 `await` 模型、子进程、文件同步或用户。
    pub async fn with_write_retry<T, F>(&self, mut op: F) -> Result<T, StoreError>
    where
        F: for<'a> FnMut(&'a mut dyn Executor) -> BoxFuture<'a, Result<T, StoreError>> + Send,
        T: Send,
    {
        let mut attempt = 0u32;
        loop {
            let mut handle = self.inner.clone();
            let outcome: Result<T, StoreError> = async {
                let mut tx = handle.transaction().await.map_err(map_toasty)?;
                let value = op(&mut tx).await?;
                tx.commit().await.map_err(map_toasty)?;
                Ok(value)
            }
            .await;

            match outcome {
                Ok(value) => return Ok(value),
                // 竞争失败的第一手信号是错误而不是 0 行（§8.7）。
                Err(StoreError::Contended) if attempt < self.retry.max_retries => {
                    let delay = self.retry.delay_for(attempt);
                    attempt += 1;
                    tracing::debug!(attempt, ?delay, "写入争用，退避重试");
                    tokio::time::sleep(delay).await;
                }
                Err(other) => return Err(other),
            }
        }
    }

    /// 逐表 `CREATE TABLE IF NOT EXISTS`、逐列 `ALTER TABLE ADD COLUMN`，再建索引。
    ///
    /// 幂等：重复调用什么都不做。**没有迁移脚本目录**——每张表的 DDL 常量就放在模型
    /// 旁边，一个测试断言它与 toasty 为空库生成的 DDL 字节相等（§8.2）。
    /// 在**一条普通（非 MVCC）连接**上，把已存在的文件库补到当前 schema。
    ///
    /// **为什么不顺着 [`Db::ensure_schema`] 那条池连接补**：MVCC 下 DDL 不落盘。实测
    /// （2026-09-20，真实旧库 + 委派那两列）：同一条 `ALTER TABLE … ADD COLUMN` 在普通
    /// 连接上重开可见；在 `concurrent_writes()` 的池连接上返回 `Ok`、日志照打"补一列"，
    /// 但重开就没了——同进程随后每条用到新列的语句都 `no such column`，重启也一样。
    /// 于是"schema 只增不改、连上时补列"（§8.2）在旧库上等于没有，而旧库升级恰恰只能靠它。
    /// 建池之后 [`Db::ensure_schema`] 只核对：文件库还缺列就报错，不再假装补上。
    ///
    /// 只处理**已存在**的文件；新文件交给 `push_schema`，内存库没有文件、由
    /// `ensure_schema` 在池上补。全程幂等。
    async fn migrate_file(path: &Path) -> Result<(), StoreError> {
        let database = turso::Builder::new_local(&path.to_string_lossy())
            .build()
            .await
            .map_err(|error| StoreError::Io(format!("打开 {} 失败：{error}", path.display())))?;
        let conn = database
            .connect()
            .map_err(|error| StoreError::Io(format!("连上 {} 失败：{error}", path.display())))?;

        // 分两段：**先一次读清**（表清单、每张表的列、索引名），把读游标连同连接一起丢掉，
        // 再在**一条只写的连接**上改。
        //
        // 必须这么分：turso 的读游标拖着一条读事务，DDL 要的是写事务，同一条连接上"边读
        // 边改"会 panic 在 `vdbe/execute.rs` 的 `SetCookie`（`invalid transaction state for
        // SetCookie: TransactionState::Read, should be write`，实测 2026-09-20）。`ensure_schema`
        // 那条路没炸，推测是它每句都走 toasty（`sql::query` / `sql::statement`）把语句收得
        // 更干净；不管原因是什么，**别在裸连接上照它那写法来**。
        let mut existing: Vec<String> = Vec::new();
        let mut present: Vec<(&str, Vec<String>)> = Vec::new();
        let mut indexes: Vec<String> = Vec::new();
        {
            let mut rows = conn
                .query("SELECT name FROM sqlite_master WHERE type = 'table'", ())
                .await
                .map_err(|error| StoreError::Other(error.to_string()))?;
            while let Some(row) = rows
                .next()
                .await
                .map_err(|error| StoreError::Other(error.to_string()))?
            {
                if let Some(turso::Value::Text(name)) = row
                    .get_value(0)
                    .map_err(|error| StoreError::Other(error.to_string()))?
                    .into()
                {
                    existing.push(name);
                }
            }
        }
        for table in models::TABLES {
            if !existing.iter().any(|name| name == table.name) {
                continue;
            }
            let mut columns: Vec<String> = Vec::new();
            {
                let mut rows = conn
                    .query(
                        &format!("SELECT name FROM pragma_table_info('{}')", table.name),
                        (),
                    )
                    .await
                    .map_err(|error| StoreError::Other(error.to_string()))?;
                while let Some(row) = rows
                    .next()
                    .await
                    .map_err(|error| StoreError::Other(error.to_string()))?
                {
                    if let Some(turso::Value::Text(name)) = row
                        .get_value(0)
                        .map_err(|error| StoreError::Other(error.to_string()))?
                        .into()
                    {
                        columns.push(name);
                    }
                }
            }
            present.push((table.name, columns));
        }
        {
            let mut rows = conn
                .query("SELECT name FROM sqlite_master WHERE type = 'index'", ())
                .await
                .map_err(|error| StoreError::Other(error.to_string()))?;
            while let Some(row) = rows
                .next()
                .await
                .map_err(|error| StoreError::Other(error.to_string()))?
            {
                if let turso::Value::Text(name) = row
                    .get_value(0)
                    .map_err(|error| StoreError::Other(error.to_string()))?
                {
                    indexes.push(name);
                }
            }
        }
        drop(conn);
        drop(database);

        let database = turso::Builder::new_local(&path.to_string_lossy())
            .build()
            .await
            .map_err(|error| StoreError::Io(format!("打开 {} 失败：{error}", path.display())))?;
        let conn = database
            .connect()
            .map_err(|error| StoreError::Io(format!("连上 {} 失败：{error}", path.display())))?;

        for table in models::TABLES {
            let Some((_, columns)) = present.iter().find(|(name, _)| *name == table.name) else {
                let create = table
                    .ddl
                    .replacen("CREATE TABLE ", "CREATE TABLE IF NOT EXISTS ", 1);
                conn.execute(&create, ())
                    .await
                    .map_err(|error| StoreError::Other(error.to_string()))?;
                continue;
            };
            for column in table.columns {
                if columns.iter().any(|name| name == column.name) {
                    continue;
                }
                tracing::info!(table = table.name, column = column.name, "补一列");
                conn.execute(
                    &format!(
                        "ALTER TABLE \"{}\" ADD COLUMN \"{}\" {}",
                        table.name, column.name, column.clause
                    ),
                    (),
                )
                .await
                .map_err(|error| StoreError::Other(error.to_string()))?;
                if let Some(backfill) = column.backfill {
                    // 补完之后**已有的行**是空的，默认值答不出它们该是什么——回填就写在
                    // 列旁边（`ColumnSpec::backfill`），这条路径与 `ensure_schema` 用同一份。
                    tracing::info!(table = table.name, column = column.name, "回填新列");
                    conn.execute(backfill, ())
                        .await
                        .map_err(|error| StoreError::Other(error.to_string()))?;
                }
            }
        }
        for index in models::INDEXES {
            // 与 `ensure_schema` 同一份判据：按**索引名**比对（`CREATE INDEX` 的语句文本
            // 各版本可能不同，拿整句去比会重复建，而已存在时再建一次是错）。
            if indexes
                .iter()
                .any(|name| index.contains(&format!("\"{name}\"")))
            {
                continue;
            }
            conn.execute(index, ())
                .await
                .map_err(|error| StoreError::Other(error.to_string()))?;
        }
        Ok(())
    }

    /// 启动期对库做一次写：只建不写的新文件，Turso 在同一进程里重开会报 `database is locked`
    /// （实测；写过一次就好）。写的是一条什么都不匹配的 `DELETE`。
    pub async fn first_write(&self) -> Result<(), StoreError> {
        self.with_write_retry(|ex| {
            Box::pin(async move {
                toasty::sql::statement("DELETE FROM deliveries WHERE id = ''")
                    .exec(ex)
                    .await
                    .map_err(map_toasty)?;
                Ok(())
            }) as BoxFuture<'_, Result<(), StoreError>>
        })
        .await
    }

    pub async fn ensure_schema(&self) -> Result<(), StoreError> {
        // DDL 不进 `BEGIN CONCURRENT`：建表 / 加列是连接期的单线程动作，没有竞争者，而
        // MVCC 对 DDL 的事务语义不在 spike 的实测范围内——不拿一个没验过的东西去承担
        // 一个本来就不需要的保证。
        let mut conn = self.inner.connection().await.map_err(map_toasty)?;

        for table in models::TABLES {
            let existing = table_columns(&mut conn, table.name).await?;
            match existing {
                None => {
                    let create =
                        table
                            .ddl
                            .replacen("CREATE TABLE ", "CREATE TABLE IF NOT EXISTS ", 1);
                    toasty::sql::statement(create)
                        .exec(&mut conn)
                        .await
                        .map_err(map_toasty)?;
                }
                Some(present) => {
                    for column in table.columns {
                        if present.iter().any(|name| name == column.name) {
                            continue;
                        }
                        // 文件库走到这里说明[建池之前那一次迁移](migrate_file)没做或做漏了。
                        // **宁可报错也不假装补上**：在这条 MVCC 连接上 `ALTER` 会返回 Ok、
                        // 然后重开就没了（实测 2026-09-20），静默丢掉比起不来更坏。
                        if self.path.is_some() {
                            return Err(StoreError::Io(format!(
                                "{} 缺一列 {}：文件库的补列必须走建池之前的迁移（Db::connect），\
                                 在已建池的连接上补会静默丢掉",
                                table.name, column.name
                            )));
                        }
                        tracing::info!(table = table.name, column = column.name, "补一列");
                        toasty::sql::statement(format!(
                            "ALTER TABLE \"{}\" ADD COLUMN \"{}\" {}",
                            table.name, column.name, column.clause
                        ))
                        .exec(&mut conn)
                        .await
                        .map_err(map_toasty)?;
                        if let Some(backfill) = column.backfill {
                            // 与 [`Db::migrate_file`] 同一份材料：列旁边写着回填，两条升级
                            // 路径就不会有一条漏掉（这条是内存库那条）。
                            tracing::info!(table = table.name, column = column.name, "回填新列");
                            toasty::sql::statement(backfill)
                                .exec(&mut conn)
                                .await
                                .map_err(map_toasty)?;
                        }
                    }
                }
            }
        }

        let present = index_names(&mut conn).await?;
        for index in models::INDEXES {
            if present
                .iter()
                .any(|name| index.contains(&format!("\"{name}\"")))
            {
                continue;
            }
            toasty::sql::statement(*index)
                .exec(&mut conn)
                .await
                .map_err(map_toasty)?;
        }
        Ok(())
    }

    /// 库里每张表当前的 `CREATE TABLE` 原文，按表名排序。DDL 字节对齐测试读它。
    pub async fn table_ddl(&self) -> Result<Vec<(String, String)>, StoreError> {
        let mut conn = self.inner.connection().await.map_err(map_toasty)?;
        let rows = toasty::sql::query(
            "SELECT name, sql FROM sqlite_master WHERE type = 'table' ORDER BY name",
        )
        .exec(&mut conn)
        .await
        .map_err(map_toasty)?;

        let mut out = Vec::new();
        for row in &rows {
            let name = column_string(row, 0);
            let sql = column_string(row, 1);
            // `sqlite_*` 是自动索引的影子，`__turso_internal_*` 是 MVCC 自己的元数据表
            // ——两者都不是 komo 的表，不该出现在 DDL 对齐里。
            if let (Some(name), Some(sql)) = (name, sql)
                && !name.starts_with("sqlite_")
                && !name.starts_with("__")
            {
                out.push((name, sql));
            }
        }
        Ok(out)
    }
}

/// 每连接页缓存上限，单位 KiB（`PRAGMA cache_size` 的负值语义）。
///
/// 2 MiB：`turso_core::storage::page_cache` 默认 2000 页 × 4 KiB ≈ 8 MiB，
/// 乘上 [`DbOptions::pool_size`] 默认的 8 个连接约 64 MiB 常驻。压到这里之后
/// 8 连接上限约 16 MiB。`PRAGMA cache_size` 的负数表示 KiB
/// （`turso_core` 的 `translate/pragma.rs::update_cache_size`：
/// `kb = |value| * 1024`，再除以页大小换算成页数），与 SQLite 一致。
const PAGE_CACHE_SIZE_KIB: i64 = -2048;

/// 把 `PRAGMA data_sync_retry = 1` 与 `PRAGMA cache_size` 打到**每一个池槽**上。
///
/// 它们都是每连接状态（`data_sync_retry` 见 `connection.rs:452`；`cache_size` 对应的
/// `Pager::page_cache` 每个连接各自一份），而 toasty 的驱动没有留连接建立钩子——所以
/// 这里同时握住 `pool_size` 个连接，逼 deadpool 把每个槽都创建出来，逐个设完再一起还
/// 回去。
///
/// `cache_size` 在 MVCC 连接上确实生效，不是「返回 Ok 却什么都不做」那一类坑：它不是
/// DDL，不经 `BEGIN CONCURRENT`，`translate_pragma` 直接拿到 `compile_cmd` 传下来的那把
/// `Arc<Pager>`（MVCC 游标的 `get_pager()` 转发到同一个 `btree_cursor.get_pager()`，读写
/// 共用一个 Pager/PageCache），调 `pager.change_page_cache_size` 原地 `resize`，
/// 返回 `TransactionMode::None`（实测：源码位置
/// `~/.cargo/registry/.../turso_core-0.7.2/translate/pragma.rs:353-360,1775-1823`，
/// `storage/pager.rs:3432`）。
///
/// TODO(decide: 池槽被健康检查淘汰后重建的那一个不会再被设到——`data_sync_retry` 原有
/// 的这条限制同样适用于这里新加的 `cache_size`。彻底的做法是给
/// `vendor/toasty-driver-turso` 的 `Driver::connect` 加一个 pragma 钩子，但那会把 vendor
/// 从「只改 manifest」变成「改代码」——先记在这里，等编排者拍板。)
async fn prime_connections(db: &toasty::Db, pool_size: usize) -> Result<(), StoreError> {
    let mut held = Vec::with_capacity(pool_size);
    for _ in 0..pool_size.max(1) {
        let mut conn = db.connection().await.map_err(map_toasty)?;
        toasty::sql::statement("PRAGMA data_sync_retry = 1")
            .exec(&mut conn)
            .await
            .map_err(map_toasty)?;
        toasty::sql::statement(format!("PRAGMA cache_size = {PAGE_CACHE_SIZE_KIB}"))
            .exec(&mut conn)
            .await
            .map_err(map_toasty)?;
        held.push(conn);
    }
    drop(held);
    Ok(())
}

/// 一张表现有的列名；表不存在时 `None`。
///
/// 列名从 `pragma_table_info` 读，**不从 `sqlite_master.sql` 里找子串**：turso 的
/// `ALTER TABLE … DROP COLUMN` 会把存下来的 DDL 原文重写成不带引号的形状，对着它做
/// 子串匹配会把每一列都判成"缺"，然后 `ADD COLUMN` 报 duplicate column name——一条
/// 在真实升级路径上才会踩到的路。
/// 库里已有的索引名。
async fn index_names(conn: &mut dyn Executor) -> Result<Vec<String>, StoreError> {
    let rows = toasty::sql::query("SELECT name FROM sqlite_master WHERE type = 'index'")
        .exec(conn)
        .await
        .map_err(map_toasty)?;
    Ok(rows
        .iter()
        .filter_map(|row| column_string(row, 0))
        .collect())
}

async fn table_columns(
    conn: &mut dyn Executor,
    name: &str,
) -> Result<Option<Vec<String>>, StoreError> {
    let exists =
        toasty::sql::query("SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?1")
            .bind(name.to_string())
            .exec(&mut *conn)
            .await
            .map_err(map_toasty)?;
    if exists.is_empty() {
        return Ok(None);
    }
    let rows = toasty::sql::query("SELECT name FROM pragma_table_info(?1)")
        .bind(name.to_string())
        .exec(conn)
        .await
        .map_err(map_toasty)?;
    Ok(Some(
        rows.iter()
            .filter_map(|row| column_string(row, 0))
            .collect(),
    ))
}

// ---------------------------------------------------------------- raw SQL 取值

/// 取 raw 查询结果里的第 `index` 列（文本）。
pub fn column_string(row: &toasty::stmt::Value, index: usize) -> Option<String> {
    match column(row, index)? {
        toasty::stmt::Value::String(text) => Some(text.to_string()),
        _ => None,
    }
}

/// 取第 `index` 列（整数）。SQLite 的整数宽度不固定，所以窄类型也收。
pub fn column_i64(row: &toasty::stmt::Value, index: usize) -> Option<i64> {
    match column(row, index)? {
        toasty::stmt::Value::I64(n) => Some(*n),
        toasty::stmt::Value::I32(n) => Some(i64::from(*n)),
        toasty::stmt::Value::I16(n) => Some(i64::from(*n)),
        toasty::stmt::Value::I8(n) => Some(i64::from(*n)),
        toasty::stmt::Value::U64(n) => i64::try_from(*n).ok(),
        toasty::stmt::Value::U32(n) => Some(i64::from(*n)),
        toasty::stmt::Value::Bool(b) => Some(i64::from(*b)),
        _ => None,
    }
}

/// 取第 `index` 列（BLOB）。
pub fn column_bytes(row: &toasty::stmt::Value, index: usize) -> Option<Vec<u8>> {
    match column(row, index)? {
        toasty::stmt::Value::Bytes(bytes) => Some(bytes.clone()),
        _ => None,
    }
}

fn column(row: &toasty::stmt::Value, index: usize) -> Option<&toasty::stmt::Value> {
    match row {
        toasty::stmt::Value::Record(record) => record.get(index),
        // 单列查询有的驱动直接给标量。
        other if index == 0 => Some(other),
        _ => None,
    }
}

// ---------------------------------------------------------------- 时间

/// `Timestamp` → 列里存的 i64（unix **纳秒**）。
///
/// 秒精度会把 `MemoryItem` 这种带时间戳的值类型在一次 put / get 之后改掉——存进去什么
/// 读出来就该是什么，所以存全精度。i64 纳秒覆盖 1970 ± 292 年。
pub fn to_ts(at: Timestamp) -> i64 {
    i64::try_from(at.as_nanosecond()).unwrap_or(i64::MAX)
}

/// 列里的 i64 → `Timestamp`。
pub fn from_ts(raw: i64) -> Timestamp {
    Timestamp::from_nanosecond(i128::from(raw)).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// 可选时间 → i64，`None` 记作哨兵 `0`。
///
/// **`0` 就是 1970-01-01T00:00:00Z**，而那个时刻在 komo 里没有意义（§8 的每个时间都是
/// 运行期产生的），所以用它当"未设置"比多开一列可空时间省事。
pub fn to_ts_opt(at: Option<Timestamp>) -> i64 {
    at.map(to_ts).unwrap_or(0)
}

/// i64 → 可选时间，哨兵 `0` 读作 `None`。
pub fn from_ts_opt(raw: i64) -> Option<Timestamp> {
    (raw != 0).then(|| from_ts(raw))
}

// ---------------------------------------------------------------- 错误

/// toasty 错误 → [`StoreError`]。
///
/// **序列化失败（MVCC 写写冲突 / `database is locked`）映射成
/// [`StoreError::Contended`]**，这就是 [`Db::with_write_retry`] 认出"该重试"的方式：
/// 谓词是 `is_serialization_failure()`，不是字符串匹配（§8.2）。
pub fn map_toasty(error: toasty::Error) -> StoreError {
    if error.is_serialization_failure() {
        StoreError::Contended
    } else {
        StoreError::Other(error.to_string())
    }
}

/// JSON 编码一个要进 TEXT 列的值。
pub fn encode<T: serde::Serialize>(value: &T) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(|e| StoreError::Other(format!("列编码失败：{e}")))
}

/// 解码一个 TEXT 列里的 JSON。
pub fn decode<T: serde::de::DeserializeOwned>(raw: &str, what: &str) -> Result<T, StoreError> {
    serde_json::from_str(raw).map_err(|e| StoreError::Corrupt(format!("{what} 解析失败：{e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::DeliveryRow;

    async fn temp() -> (Db, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("临时目录");
        let db = Db::connect(dir.path().join("aux.db"))
            .await
            .expect("打开库");
        (db, dir)
    }

    /// 在**普通（非 MVCC）连接**上跑一句 SQL。
    ///
    /// 测试里造"旧形状"必须用它：在池连接上做 DDL 会静默丢掉，那样的测试两边都在空转
    /// （`a_missing_column_is_added_in_place` 原来就是这样，真机上"旧库升级起不来"才漏过去）。
    async fn plain_exec(path: &Path, sql: &str) {
        let db = turso::Builder::new_local(&path.to_string_lossy())
            .build()
            .await
            .expect("打开普通连接");
        let conn = db.connect().expect("连接");
        conn.execute(sql, ()).await.expect("执行");
    }

    /// 用**另一条新连接**问一次列清单——形状是不是真的落盘了，只有它能回答。
    async fn plain_columns(path: &Path, table: &str) -> Vec<String> {
        let db = turso::Builder::new_local(&path.to_string_lossy())
            .build()
            .await
            .expect("打开普通连接");
        let conn = db.connect().expect("连接");
        let mut rows = conn
            .query(
                &format!("SELECT name FROM pragma_table_info('{table}')"),
                (),
            )
            .await
            .expect("查列");
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.expect("下一行") {
            if let turso::Value::Text(name) = row.get_value(0).expect("取值") {
                out.push(name);
            }
        }
        out
    }

    /// 用**普通连接**把整张 schema 按"旧形状"摆出来——老库就是上一个版本这样建出来的。
    ///
    /// `legacy` 给"这张表用哪份 DDL"（比如去掉新列的 runs）。不先开池是必要的：池的连接
    /// 释放得慢，普通连接上去改会 `database is locked`；而"先建池再改"正是空转测试的写法。
    async fn plain_build_old(path: &Path, legacy: Option<(&str, String)>) {
        for table in crate::models::TABLES {
            let ddl = match &legacy {
                Some((name, ddl)) if *name == table.name => ddl.clone(),
                _ => table.ddl.to_string(),
            };
            plain_exec(
                path,
                &ddl.replacen("CREATE TABLE ", "CREATE TABLE IF NOT EXISTS ", 1),
            )
            .await;
        }
        for index in crate::models::INDEXES {
            // 老库的 matters 表没有 `next_run_at`，也就没有这条索引：它要等补列之后才建。
            if matches!(&legacy, Some(("matters", _))) && index.contains("matters_next_run") {
                continue;
            }
            plain_exec(path, index).await;
        }
    }

    async fn insert(db: &Db, id: String) -> Result<(), StoreError> {
        db.with_write_retry(move |ex| {
            let id = id.clone();
            Box::pin(async move {
                toasty::create!(DeliveryRow {
                    id,
                    platform: "test",
                    chat_id: "c",
                    is_home: false,
                    outbound: "",
                    approval_id: None as Option<String>,
                    state: "pending",
                    attempts: 0_i64,
                    last_error: None as Option<String>,
                    created_at: 0_i64,
                    updated_at: 0_i64,
                })
                .exec(ex)
                .await
                .map_err(map_toasty)?;
                Ok(())
            }) as BoxFuture<'_, Result<(), StoreError>>
        })
        .await
    }

    /// 验收 ③：两个写入器对**不同**行并发提交不互相阻塞。
    ///
    /// spike 实测 autocommit 下 200 次只成 6 次，包进事务 200/200 全成——这条测试锁住
    /// 的就是"每个写都进 `db.transaction()`"这条规则（§8.2）。
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_writers_on_different_rows_never_block_each_other() {
        const ROUNDS: usize = 60;
        let (db, _dir) = temp().await;

        let mut handles = Vec::new();
        for writer in 0..2 {
            let db = db.clone();
            handles.push(tokio::spawn(async move {
                let mut failures = Vec::new();
                for round in 0..ROUNDS {
                    if let Err(error) = insert(&db, format!("w{writer}-{round}")).await {
                        failures.push(error);
                    }
                }
                failures
            }));
        }

        let mut failures = Vec::new();
        for handle in handles {
            failures.extend(handle.await.expect("写入任务没有 panic"));
        }
        assert!(failures.is_empty(), "并发写不同行不该失败：{failures:?}");

        let count = db
            .read(|ex| {
                Box::pin(async move {
                    DeliveryRow::all()
                        .count()
                        .exec(ex)
                        .await
                        .map_err(map_toasty)
                }) as BoxFuture<'_, Result<u64, StoreError>>
            })
            .await
            .unwrap();
        assert_eq!(count, (ROUNDS * 2) as u64);
    }

    /// 验收 ④：同一行冲突时，一方重试成功，而且**只应用一次**。
    ///
    /// 两个写入器都读同一行、各自 +1、再写回。读-改-写在一个 `BEGIN CONCURRENT` 事务
    /// 里，所以败者拿到 serialization failure、整段干净重跑，绝不双重应用——最终计数正
    /// 好是写入次数。
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_conflicted_write_is_retried_and_applied_exactly_once() {
        const WRITERS: i64 = 4;
        const EACH: i64 = 15;
        let (db, _dir) = temp().await;
        insert(&db, "counter".to_string()).await.unwrap();

        let mut handles = Vec::new();
        for _ in 0..WRITERS {
            let db = db.clone();
            handles.push(tokio::spawn(async move {
                for _ in 0..EACH {
                    db.with_write_retry(|ex| {
                        Box::pin(async move {
                            let mut row = DeliveryRow::filter_by_id("counter")
                                .get(&mut *ex)
                                .await
                                .map_err(map_toasty)?;
                            let next = row.attempts + 1;
                            row.update()
                                .attempts(next)
                                .exec(&mut *ex)
                                .await
                                .map_err(map_toasty)?;
                            Ok(())
                        }) as BoxFuture<'_, Result<(), StoreError>>
                    })
                    .await
                    .expect("重试之后应当成功");
                }
            }));
        }
        for handle in handles {
            handle.await.expect("写入任务没有 panic");
        }

        let final_value = db
            .read(|ex| {
                Box::pin(async move {
                    DeliveryRow::filter_by_id("counter")
                        .get(ex)
                        .await
                        .map_err(map_toasty)
                        .map(|row| row.attempts)
                }) as BoxFuture<'_, Result<i64, StoreError>>
            })
            .await
            .unwrap();
        assert_eq!(
            final_value,
            WRITERS * EACH,
            "每次自增只能应用一次——少了是丢写，多了是重跑时双重应用"
        );
    }

    /// 验收 ⑫：关掉再打开，`ensure_schema` 幂等，数据读得回来。
    #[tokio::test]
    async fn reopening_an_existing_file_keeps_the_schema_and_the_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aux.db");

        let db = Db::connect(&path).await.unwrap();
        insert(&db, "kept".to_string()).await.unwrap();
        let before = db.table_ddl().await.unwrap();
        drop(db);

        let db = Db::connect(&path).await.unwrap();
        // 幂等：再跑一次什么都不做。
        db.ensure_schema().await.unwrap();
        db.ensure_schema().await.unwrap();
        let after = db.table_ddl().await.unwrap();
        assert_eq!(before, after, "重开之后 schema 不该变");

        let found = db
            .read(|ex| {
                Box::pin(async move {
                    DeliveryRow::filter_by_id("kept")
                        .first()
                        .exec(ex)
                        .await
                        .map_err(map_toasty)
                }) as BoxFuture<'_, Result<Option<DeliveryRow>, StoreError>>
            })
            .await
            .unwrap();
        assert!(found.is_some(), "重开之后行还在");
    }

    /// 旧库缺一列时，**重开**（建池之前的迁移）补得上，而且补完能写能读。
    ///
    /// 造"旧形状"与"确认它真的落盘"都必须在**普通连接**上做：在池连接上做 DDL 会静默丢掉，
    /// 那样的测试两边都在空转——这一条原来就是那样写的，所以真机上"旧库升级起不来"才漏
    /// 过去了。`plain_columns` 用**另一条新连接**问同一件事，就是为了不让这条再空转。
    #[tokio::test]
    async fn a_missing_column_is_added_on_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aux.db");

        // 旧形状：deliveries 少一列。
        let legacy = crate::models::delivery::DDL.replace(r#""thread" TEXT, "#, "");
        assert!(!legacy.contains("thread"), "旧形状里不该有 thread");
        plain_build_old(&path, Some(("deliveries", legacy))).await;

        let before = plain_columns(&path, "deliveries").await;
        assert!(
            !before.iter().any(|name| name == "thread"),
            "旧形状没落盘，后面的断言就没有意义：{before:?}"
        );

        // 重开：迁移在建池之前把它补回来，而且**落盘**。
        let db = Db::connect(&path).await.unwrap();
        let after = plain_columns(&path, "deliveries").await;
        assert!(
            after.iter().any(|name| name == "thread"),
            "补回来了，而且落盘：{after:?}"
        );

        insert(&db, "after-alter".to_string()).await.unwrap();
    }

    /// 去掉 `from` 起（含）的所有列的 matters DDL：老库的 matters 表就是这样建出来的。
    fn old_matters_ddl(from: &str) -> String {
        let ddl = crate::models::matter::DDL;
        let start = ddl.find(from).expect("DDL 里有这一列");
        let end = ddl.find(r#"PRIMARY KEY"#).expect("有主键");
        format!("{}{}", &ddl[..start], &ddl[end..])
    }

    /// 定时并进目标（`docs/redesign.md` P8）：说明与定时那几列在**旧形状**的 matters 表上补得回来，
    /// 旧行读出来没有定时、没有说明；`matters_next_run` 索引也建出来；之后能设定时、调度器能读到。
    #[tokio::test]
    async fn the_schedule_columns_are_added_to_an_existing_matters_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aux.db");

        let legacy = old_matters_ddl(r#""description" TEXT"#);
        assert!(!legacy.contains("schedule"), "旧形状里不该有定时列");
        plain_build_old(&path, Some(("matters", legacy))).await;
        plain_exec(
            &path,
            "INSERT INTO matters (id, revision, kind, title, state, evidence, created_at, \
             updated_at, closed_at, triggers) \
             VALUES ('g-old', 1, 'goal', '旧事项', 'active', '[]', 0, 0, 0, '[]')",
        )
        .await;
        let before = plain_columns(&path, "matters").await;
        assert!(
            !before.iter().any(|name| name == "next_run_at"),
            "{before:?}"
        );

        let db = Db::connect(&path).await.unwrap();
        let after = plain_columns(&path, "matters").await;
        for column in [
            "description",
            "schedule",
            "schedule_status",
            "next_run_at",
            "last_error",
            "migrated_from",
            "chat_session",
        ] {
            assert!(
                after.iter().any(|name| name == column),
                "{column}：{after:?}"
            );
        }

        use komo_kernel::cron::{CronJob, JobStatus, OverlapPolicy, TimeZone, Trigger};
        use komo_kernel::traits::{CronRepo, MatterRepo};
        use komo_kernel::types::ids::{CronJobId, MatterId};
        let matters = crate::repos::matter::TursoMatterRepo::new(db.clone());
        let old = matters
            .get(&MatterId::from_raw("g-old"))
            .await
            .unwrap()
            .expect("旧行还在");
        assert_eq!(old.description, None);
        let cron = crate::repos::cron::TursoCronRepo::new(db);
        assert!(
            cron.get(&CronJobId::from_raw("g-old"))
                .await
                .unwrap()
                .is_none(),
            "旧行没有定时"
        );
        // 旧行上设定时、被调度器读到：新列真的读写得通。
        let at = jiff::Timestamp::now();
        cron.put(CronJob {
            id: CronJobId::from_raw("g-old"),
            name: String::new(),
            version: 1,
            trigger: Trigger::Cron {
                expr: "0 3 * * *".into(),
                tz: TimeZone::utc(),
            },
            prompt: String::new(),
            command: Some("tar czf /tmp/backup.tgz /data".into()),
            workdir: None,
            status: JobStatus::Active,
            overlap: OverlapPolicy::Skip,
            model: None,
            effort: None,
            skills: vec![],
            max_rounds: None,
            notify: Default::default(),
            next_run_at: Some(at - jiff::SignedDuration::from_mins(1)),
            last_error: None,
            item: None,
        })
        .await
        .unwrap();
        let due = cron.due(at).await.unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].name, "旧事项", "名字是目标的标题");
        assert_eq!(
            due[0].command.as_deref(),
            Some("tar czf /tmp/backup.tgz /data")
        );
    }

    /// `triggers`（P1e）在旧形状的 matters 表上补得回来，旧行读出来是没有触发器。
    #[tokio::test]
    async fn the_triggers_column_is_added_to_an_existing_matters_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aux.db");

        // 旧形状 = 没有 `triggers`，也没有它之后加的列（说明与定时那几列）。
        let legacy = old_matters_ddl(r#""triggers" TEXT NOT NULL, "#);
        assert!(!legacy.contains("triggers"), "旧形状里不该有这一列");
        plain_build_old(&path, Some(("matters", legacy))).await;
        plain_exec(
            &path,
            "INSERT INTO matters (id, revision, kind, title, state, evidence, created_at, \
             updated_at, closed_at) VALUES ('g-old', 1, 'goal', '旧事项', 'active', '[]', 0, 0, 0)",
        )
        .await;
        let before = plain_columns(&path, "matters").await;
        assert!(
            !before.iter().any(|name| name == "triggers"),
            "旧形状没落盘：{before:?}"
        );

        let db = Db::connect(&path).await.unwrap();
        let after = plain_columns(&path, "matters").await;
        assert!(
            after.iter().any(|name| name == "triggers"),
            "补回来了，而且落盘：{after:?}"
        );
        use komo_kernel::traits::MatterRepo;
        let old = crate::repos::matter::TursoMatterRepo::new(db)
            .get(&komo_kernel::types::ids::MatterId::from_raw("g-old"))
            .await
            .unwrap()
            .expect("旧行还在");
        assert!(old.triggers.is_empty());
    }

    /// `superseded_by` 在旧形状的 memory_items 表上补得回来（§9.8 的加列规则）。
    #[tokio::test]
    async fn the_superseded_by_column_is_added_to_an_existing_memory_items_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aux.db");

        let legacy = crate::models::memory_item::DDL.replace(r#""superseded_by" TEXT, "#, "");
        assert!(!legacy.contains("superseded_by"), "旧形状里不该有这一列");
        plain_build_old(&path, Some(("memory_items", legacy))).await;

        let before = plain_columns(&path, "memory_items").await;
        assert!(
            !before.iter().any(|name| name == "superseded_by"),
            "旧形状没落盘：{before:?}"
        );

        Db::connect(&path).await.unwrap();
        let after = plain_columns(&path, "memory_items").await;
        assert!(
            after.iter().any(|name| name == "superseded_by"),
            "补回来了，而且落盘：{after:?}"
        );
    }

    /// `consolidated_at`（§9.8 的游标）在旧形状的 memory_items 表上补得回来。
    #[tokio::test]
    async fn the_consolidated_at_column_is_added_to_an_existing_memory_items_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aux.db");

        let legacy = crate::models::memory_item::DDL.replace(r#""consolidated_at" INTEGER, "#, "");
        assert!(!legacy.contains("consolidated_at"), "旧形状里不该有这一列");
        plain_build_old(&path, Some(("memory_items", legacy))).await;

        let before = plain_columns(&path, "memory_items").await;
        assert!(!before.iter().any(|name| name == "consolidated_at"));

        Db::connect(&path).await.unwrap();
        let after = plain_columns(&path, "memory_items").await;
        assert!(
            after.iter().any(|name| name == "consolidated_at"),
            "补回来了，而且落盘：{after:?}"
        );
    }

    /// 采纳两列（§9.10）在旧形状的 memory_items 表上补得回来，旧行读出来是 NULL。
    #[tokio::test]
    async fn the_adoption_columns_are_added_to_an_existing_memory_items_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aux.db");

        let legacy = crate::models::memory_item::DDL.replace(
            r#""adopted_count" INTEGER, "last_adopted_at" INTEGER, "#,
            "",
        );
        assert!(!legacy.contains("adopted"), "旧形状里不该有这两列");
        plain_build_old(&path, Some(("memory_items", legacy))).await;

        Db::connect(&path).await.unwrap();
        let after = plain_columns(&path, "memory_items").await;
        for column in ["adopted_count", "last_adopted_at"] {
            assert!(
                after.iter().any(|name| name == column),
                "{column} 补回来了，而且落盘：{after:?}"
            );
        }
    }

    /// 使用方式两列（§9.2）在旧形状的 memory_items 表上补得回来，旧行读出来是 NULL。
    #[tokio::test]
    async fn the_application_columns_are_added_to_an_existing_memory_items_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aux.db");

        let legacy = crate::models::memory_item::DDL
            .replace(r#""application" TEXT, "applies_when" TEXT, "#, "");
        assert!(!legacy.contains("applies_when"), "旧形状里不该有这两列");
        plain_build_old(&path, Some(("memory_items", legacy))).await;

        Db::connect(&path).await.unwrap();
        let after = plain_columns(&path, "memory_items").await;
        for column in ["application", "applies_when"] {
            assert!(
                after.iter().any(|name| name == column),
                "{column} 补回来了，而且落盘：{after:?}"
            );
        }
    }

    /// 归属一列（`docs/goals.md` §6）在旧形状的 memory_items 表上补得回来，旧行读出来是 NULL。
    #[tokio::test]
    async fn the_belongs_to_column_is_added_to_an_existing_memory_items_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aux.db");

        let legacy = crate::models::memory_item::DDL.replace(r#""belongs_to" TEXT, "#, "");
        assert!(!legacy.contains("belongs_to"), "旧形状里不该有这一列");
        plain_build_old(&path, Some(("memory_items", legacy))).await;

        Db::connect(&path).await.unwrap();
        let after = plain_columns(&path, "memory_items").await;
        assert!(
            after.iter().any(|name| name == "belongs_to"),
            "belongs_to 补回来了，而且落盘：{after:?}"
        );
    }

    /// `cron_jobs.command`（命令直跑模式，Cron 加法字段）在**旧形状**的表上补得回来，
    /// 旧行读成 `None`（这一列本来就没有），命令 Job 经回填逐字进到目标的定时里。
    #[tokio::test]
    async fn the_command_column_is_added_to_an_existing_cron_jobs_table_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aux.db");

        let legacy = crate::models::cron_job::DDL.replace(r#""command" TEXT, "#, "");
        assert!(!legacy.contains(r#""command""#), "旧形状里不该有 command");
        plain_build_old(&path, Some(("cron_jobs", legacy))).await;

        let before = plain_columns(&path, "cron_jobs").await;
        assert!(
            !before.iter().any(|name| name == "command"),
            "旧形状没落盘：{before:?}"
        );

        let db = Db::connect(&path).await.unwrap();
        let after = plain_columns(&path, "cron_jobs").await;
        assert!(
            after.iter().any(|name| name == "command"),
            "补回来了，而且落盘：{after:?}"
        );

        // 命令 Job 逐字往返：新列既补得回来，也真的读写得通——回填（读 `cron_jobs`）要用它。
        use crate::models::CronJobRow;
        use komo_kernel::traits::CronRepo;
        use komo_kernel::types::ids::CronJobId;
        db.with_write_retry(|ex| {
            Box::pin(async move {
                toasty::create!(CronJobRow {
                    id: "job-cmd",
                    name: "backup",
                    version: 1,
                    trigger: r#"{"kind":"cron","expr":"0 3 * * *","tz":"UTC"}"#,
                    prompt: "",
                    command: Some("tar czf /tmp/backup.tgz /data".to_string()),
                    workdir: None::<String>,
                    status: "active",
                    overlap: "skip",
                    model: None::<String>,
                    effort: None::<String>,
                    skills: "[]",
                    max_rounds: 0,
                    notify: "always",
                    next_run_at: 0,
                    last_error: None::<String>,
                    created_at: 0,
                    updated_at: 0,
                })
                .exec(ex)
                .await
                .map_err(map_toasty)?;
                Ok(())
            }) as BoxFuture<'_, Result<(), StoreError>>
        })
        .await
        .unwrap();
        crate::repos::cron_backfill::backfill_cron_into_goals(&db)
            .await
            .unwrap();
        let repo = crate::repos::cron::TursoCronRepo::new(db);
        let read = repo
            .get(&CronJobId::from_raw("job-cmd"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            read.command.as_deref(),
            Some("tar czf /tmp/backup.tgz /data")
        );
        assert_eq!(read.prompt, "", "命令 Job 的 prompt 写空串");
    }

    /// 时间列是 unix 纳秒，`0` 是"未设置"。
    #[test]
    fn a_timestamp_round_trips_at_full_precision() {
        let at = "2026-09-15T08:00:00.123456789Z"
            .parse::<jiff::Timestamp>()
            .unwrap();
        assert_eq!(from_ts(to_ts(at)), at);
        assert_eq!(to_ts_opt(None), 0);
        assert_eq!(from_ts_opt(0), None);
        assert_eq!(from_ts_opt(to_ts(at)), Some(at));
    }

    #[test]
    fn the_backoff_grows_and_then_stops_growing() {
        let retry = RetryConfig::default();
        assert!(retry.delay_for(0) < retry.delay_for(3));
        assert_eq!(retry.delay_for(30), retry.max_delay);
    }

    /// `models::INDEXES` 真的建出来了。
    ///
    /// 这一条不是形式主义：MVCC 下 DDL 只在"这个库上没有别的连接"时才成功，而失败
    /// 的形状是 `database is locked` —— 如果 `ensure_schema` 挪到连接池铺开之后，索引
    /// 会**静默地**一个都建不出来（见 `build` 的注释）。
    #[tokio::test]
    async fn the_declared_indexes_exist_after_connect() {
        let (db, _dir) = temp().await;
        let names = db
            .read(|ex| {
                Box::pin(async move {
                    let rows =
                        toasty::sql::query("SELECT name FROM sqlite_master WHERE type = 'index'")
                            .exec(ex)
                            .await
                            .map_err(map_toasty)?;
                    Ok(rows
                        .iter()
                        .filter_map(|row| column_string(row, 0))
                        .collect::<Vec<_>>())
                }) as BoxFuture<'_, Result<Vec<String>, StoreError>>
            })
            .await
            .unwrap();
        for declared in crate::models::INDEXES {
            let name = declared
                .split('"')
                .nth(1)
                .expect("每条 CREATE INDEX 都写着索引名");
            assert!(names.iter().any(|n| n == name), "缺索引 {name}：{names:?}");
        }
    }

    /// `data_sync_retry` 真的打到了池里的连接上——默认是 `false`，那时 fsync 出错是
    /// `panic!` 而不是 `Err`（§8.2）。
    #[tokio::test]
    async fn every_pooled_connection_reports_data_sync_retry_on() {
        let (db, _dir) = temp().await;
        for _ in 0..8 {
            let value = db
                .read(|ex| {
                    Box::pin(async move {
                        let rows = toasty::sql::query("PRAGMA data_sync_retry")
                            .exec(ex)
                            .await
                            .map_err(map_toasty)?;
                        Ok(rows.first().and_then(|row| column_i64(row, 0)))
                    }) as BoxFuture<'_, Result<Option<i64>, StoreError>>
                })
                .await
                .unwrap();
            assert_eq!(value, Some(1), "fsync 出错要能报告，而不是把进程带走");
        }
    }

    /// `cache_size` 真的打到了池里的连接上，读回来就是设进去的那个负值（KiB）——
    /// 不是返回 `Ok` 却什么都没发生的那一类坏情况。
    #[tokio::test]
    async fn every_pooled_connection_reports_the_capped_cache_size() {
        let (db, _dir) = temp().await;
        for _ in 0..8 {
            let value = db
                .read(|ex| {
                    Box::pin(async move {
                        let rows = toasty::sql::query("PRAGMA cache_size")
                            .exec(ex)
                            .await
                            .map_err(map_toasty)?;
                        Ok(rows.first().and_then(|row| column_i64(row, 0)))
                    }) as BoxFuture<'_, Result<Option<i64>, StoreError>>
                })
                .await
                .unwrap();
            assert_eq!(
                value,
                Some(PAGE_CACHE_SIZE_KIB),
                "每连接页缓存该是设定的上限"
            );
        }
    }

    /// 同一条断言在内存库上也成立——`open_memory` 走的是另一条 `build` 分支。
    #[tokio::test]
    async fn the_capped_cache_size_also_applies_to_an_in_memory_db() {
        let db = Db::open_memory().await.expect("打开内存库");
        let value = db
            .read(|ex| {
                Box::pin(async move {
                    let rows = toasty::sql::query("PRAGMA cache_size")
                        .exec(ex)
                        .await
                        .map_err(map_toasty)?;
                    Ok(rows.first().and_then(|row| column_i64(row, 0)))
                }) as BoxFuture<'_, Result<Option<i64>, StoreError>>
            })
            .await
            .unwrap();
        assert_eq!(value, Some(PAGE_CACHE_SIZE_KIB));
    }
}
