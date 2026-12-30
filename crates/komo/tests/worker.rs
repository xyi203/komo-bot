//! 派任务（`docs/lean.md` §2.2、§6.5）：脚本在真的 `komo __codemode-worker` 子进程里调 `tools.task`。任务交回
//! 结果、任务里不许再派任务、写代码的任务在自己的工作区里干活。
//!
//! 真数据目录、真 `service::start`、真子进程；模型是按输入分流的脚本。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use komo_gateway::service::test_support::driver_stream::{
    DriverStream, open_session, say, wait_keyed,
};
use komo_gateway::service::test_support::harness::{GatewayBuilder, call_round, text_round};
use komo_kernel::traits::{LlmClient, TurnDriver};
use komo_kernel::types::model::TokenUsage;
use komo_kernel::types::turn::{LlmError, Round, RoundInput, TurnRequest};

/// 按这一段最后一条用户输入分流：
///
/// - `派：<任务>` → `tools.task` 派出去（任务以 `SUB` 开头好认），再念出工具结果；
/// - `看：<短号>` → `tools.task` 看它的进度；
/// - `SUB2…` → 子任务里又想派任务，工具结果记进 `seen`；
/// - `SUB…` → 子任务做完：回答末行写状态；
/// - `[后台任务…` → 记下交回的结果，回"收到"；
/// - 其他 → 原样回一句。
struct WorkerLlm {
    events: Mutex<Vec<String>>,
    seen: Arc<Mutex<Vec<String>>>,
}

impl WorkerLlm {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(Vec::new()),
            seen: Arc::default(),
        })
    }
}

fn last_user_text(req: &TurnRequest) -> String {
    req.messages
        .iter()
        .rev()
        .find(|message| message.role == komo_kernel::types::turn::Role::User)
        .and_then(|message| message.text.clone())
        .unwrap_or_default()
}

fn start_task(prompt: &str) -> Script {
    Script::Call(
        "task",
        serde_json::json!({ "action": "start", "title": "子任务", "prompt": prompt }),
    )
}

#[async_trait::async_trait]
impl LlmClient for WorkerLlm {
    async fn begin_turn(&self, req: TurnRequest) -> Result<Box<dyn TurnDriver>, LlmError> {
        let input = last_user_text(&req);
        let script = if input.starts_with("[后台任务") {
            self.events.lock().unwrap().push(input);
            Script::Reply("收到".into())
        } else if let Some(gate) = input.strip_prefix("CODE ") {
            // 写代码的 worker：等测试看完"正在做什么"再动手，改一个文件提交，另留一个没提交的。
            assert!(input.contains("【工作区】"), "{input}");
            let gate = gate.lines().next().unwrap_or_default();
            Script::Call(
                "bash",
                serde_json::json!({
                    "description": "改问候语",
                    "command": format!(
                        "while [ ! -e .git/{gate} ]; do sleep 0.1; done; echo 你好 > hello.txt; \
                         git commit -qam 改问候语; echo 草稿 > draft.txt; \
                         cat ../../.env; \
                         (exec 3<>/dev/tcp/127.0.0.1/3128 && \
                         printf 'CONNECT evil.example:443 HTTP/1.1\\r\\n\\r\\n' >&3 && cat <&3); pwd"
                    ),
                }),
            )
        } else if let Some(dirs) = input.strip_prefix("仓：") {
            let (repo, gate) = dirs.split_once(' ').expect("仓库与闸门");
            // 沙箱开着时不给 `worktree` 也是一份自己的副本。
            Script::Call(
                "task",
                serde_json::json!({
                    "action": "start", "title": "改代码", "prompt": format!("CODE {gate}"),
                    "cwd": repo, "worktree": true,
                }),
            )
        } else if input.starts_with("SUB2") {
            start_task("SUB3 孙任务")
        } else if input.starts_with("SUB") {
            Script::Reply("做完了\n状态：完成".into())
        } else if let Some(id) = input.strip_prefix("看：") {
            Script::Call("task", serde_json::json!({ "action": "list", "id": id }))
        } else if let Some(task) = input.strip_prefix("派：") {
            start_task(task)
        } else {
            Script::Reply(input)
        };
        Ok(Box::new(ScriptDriver {
            script,
            seen: Arc::clone(&self.seen),
        }))
    }
}

enum Script {
    Reply(String),
    Call(&'static str, serde_json::Value),
}

struct ScriptDriver {
    script: Script,
    seen: Arc<Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl TurnDriver for ScriptDriver {
    async fn next(&mut self, input: RoundInput) -> Result<Round, LlmError> {
        match (&self.script, input) {
            (Script::Reply(text), _) => text_round(1, text),
            (Script::Call(tool, args), RoundInput::First) => {
                call_round(1, &format!("pc-{tool}"), tool, args.clone())
            }
            (Script::Call(..), RoundInput::ToolResults { results, .. }) => {
                let text = results
                    .first()
                    .map(|result| result.content.clone())
                    .unwrap_or_default();
                self.seen.lock().unwrap().push(text.clone());
                text_round(2, &text)
            }
        }
    }

    fn usage(&self) -> TokenUsage {
        TokenUsage::default()
    }
}

async fn start(llm: &Arc<WorkerLlm>) -> komo_gateway::service::test_support::harness::TestGateway {
    start_with(llm, "").await
}

async fn start_with(
    llm: &Arc<WorkerLlm>,
    extra: &str,
) -> komo_gateway::service::test_support::harness::TestGateway {
    let config = komo_gateway::service::test_support::harness::config_toml(extra);
    GatewayBuilder::new(&config)
        .llm(Arc::clone(llm) as Arc<dyn LlmClient>)
        .stream(DriverStream::new(Arc::clone(llm) as Arc<dyn LlmClient>))
        .start()
        .await
}

/// 派出任务：回执带短号，任务在自己的会话里做完，结果以 `[后台任务 …]` 交回派它的会话。
#[tokio::test]
async fn a_started_task_reports_back_to_the_session() {
    let llm = WorkerLlm::new();
    let mut gateway = start(&llm).await;
    let session = open_session(&gateway).await;

    // worker 很快就交回，可能赶在派它的这一轮收尾之前（交回是插话，并进这一轮），所以 `say` 回的未必是
    // 回执；回执看这一轮里工具调用的结果。
    say(&gateway, &session, "dispatch", "派：SUB 查空调").await;
    let events = gateway.events(&session).await;
    let previews: Vec<String> = events
        .iter()
        .filter_map(|event| match &event.payload {
            komo_kernel::events::EventPayload::ToolResult(result) => result.preview.clone(),
            _ => None,
        })
        .collect();
    assert!(
        previews.iter().any(|text| text.contains("已派出 #")),
        "没有派出回执：{previews:#?}"
    );

    wait_keyed(&gateway, "task-result:", Duration::from_secs(20)).await;
    let events = llm.events.lock().unwrap().clone();
    assert_eq!(events.len(), 1, "{events:#?}");
    assert!(events[0].starts_with("[后台任务 #"), "{}", events[0]);
    assert!(events[0].contains("做完了"), "{}", events[0]);

    gateway.stop().await;
}

/// 派一个 worker 去指定的仓库改代码：它在自己的工作区里干活，跑着时回执说得出在做什么，看进度时
/// 列出改了哪些文件，原来的检出一个字没动，提交取回了原仓库的分支。
#[tokio::test]
async fn a_coding_worker_changes_its_own_worktree_of_the_given_repository() {
    code_in_a_worktree(false).await;
}

/// 同一件事在沙箱里（`docs/sandbox.md`）：看不到数据目录里的密钥，名单外的网站连不上。没有 bwrap 的机器跳过。
#[tokio::test]
async fn a_sandboxed_coding_worker_delivers_the_same_and_sees_no_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().to_path_buf();
    let jails = komo_tools::jail::Jails::new(move || komo_tools::jail::JailSettings {
        enabled: true,
        data_dir: data_dir.clone(),
        memory_mib: 0,
        cpus: 0,
    });
    if let Err(error) = jails.check().await {
        eprintln!("跳过：{error}");
        return;
    }
    let komo = std::path::PathBuf::from(env!("CARGO_BIN_EXE_komo"));
    komo_tools::jail::TEST_HELPER.get_or_init(|| komo);
    code_in_a_worktree(true).await;
}

async fn code_in_a_worktree(sandboxed: bool) {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    git(&["init", "-q"]);
    std::fs::write(repo.join("hello.txt"), "hi\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "初始"]);

    let llm = WorkerLlm::new();
    let extra =
        format!("[execution]\ntask_sandbox = {sandboxed}\ntask_memory_mib = 0\ntask_cpus = 0\n");
    let mut gateway = start_with(&llm, &extra).await;
    let session = open_session(&gateway).await;
    let ask = format!("仓：{} gate", repo.display());
    let receipt = say(&gateway, &session, "dispatch", &ask).await;
    assert!(receipt.contains("独立工作区"), "{receipt}");

    let receipts = format!("/v1/sessions/{session}/receipts");
    let mut handle = String::new();
    for _ in 0..200 {
        let (_, body) = gateway.get_json(&receipts).await;
        if body["receipts"][0]["task"]["doing"] == "改问候语" {
            handle = body["receipts"][0]["target"].as_str().unwrap().to_owned();
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!handle.is_empty(), "回执没说 worker 在做什么");
    let mut copies = std::fs::read_dir(gateway.home.join("worktrees")).unwrap();
    let copy = copies
        .find_map(|entry| Some(entry.ok()?.path()).filter(|path| path.join(".git").exists()))
        .unwrap();
    std::fs::write(copy.join(".git/gate"), "").unwrap();
    wait_keyed(&gateway, "task-result:", Duration::from_secs(20)).await;

    let text = say(&gateway, &session, "status", &format!("看：{handle}")).await;
    assert!(text.contains("分支 komo/w-"), "{text}");
    assert!(
        text.contains("1 个提交，2 个文件 +1 -1，1 个文件没提交"),
        "{text}"
    );
    assert!(text.contains("+1 -1 hello.txt"), "{text}");
    assert!(text.contains("新文件 draft.txt"), "{text}");

    assert_eq!(
        std::fs::read_to_string(repo.join("hello.txt")).unwrap(),
        "hi\n"
    );
    assert_eq!(git(&["status", "--porcelain"]), "");
    let branch = format!("komo/{}", copy.file_name().unwrap().to_str().unwrap());
    assert_eq!(git(&["show", &format!("{branch}:hello.txt")]), "你好\n");
    if sandboxed {
        let seen = llm.seen.lock().unwrap().join("\n");
        assert!(seen.contains("403 Forbidden"), "{seen}");
        assert!(seen.contains("task_hosts"), "{seen}");
        assert!(!seen.contains("KOMO_LLM_API_KEY"), "{seen}");
    }
    gateway.stop().await;
}

/// 任务里不许再派任务：报错写明为什么。
#[tokio::test]
async fn a_task_cannot_start_another_task() {
    let llm = WorkerLlm::new();
    let mut gateway = start(&llm).await;
    let session = open_session(&gateway).await;

    say(&gateway, &session, "dispatch", "派：SUB2 想再派一个").await;
    wait_keyed(&gateway, "task-result:", Duration::from_secs(20)).await;
    let seen = llm.seen.lock().unwrap().clone();
    assert!(
        seen.iter().any(|text| text.contains("不能再派任务")),
        "子任务里再派该被拒并说明：{seen:#?}"
    );

    gateway.stop().await;
}

/// 归档、拿回、删除一个交回了的任务：归档后在 bot 的已归档清单里，拿回和删除后都不在。
#[tokio::test]
async fn a_finished_task_is_archived_restored_and_removed() {
    let llm = WorkerLlm::new();
    let mut gateway = start(&llm).await;
    let (_, home) = gateway.get_json("/v1/home-session").await;
    let home = home["session"].as_str().unwrap().to_owned();
    say(&gateway, &home, "dispatch", "派：SUB 查空调").await;
    wait_keyed(&gateway, "task-result:", Duration::from_secs(20)).await;
    let (_, receipts) = gateway
        .get_json(&format!("/v1/sessions/{home}/receipts"))
        .await;
    let worker = receipts["receipts"][0]["task"]["session"]
        .as_str()
        .unwrap_or_else(|| panic!("回执里有任务的会话：{receipts}"))
        .to_owned();

    let bot = komo_gateway::service::test_support::DEFAULT_BOT_ID;
    let archived = format!("/v1/bots/{bot}/archived-workers");
    for (verb, listed) in [
        ("archive", true),
        ("restore", false),
        ("archive", true),
        ("remove", false),
    ] {
        let (status, body) = gateway
            .post_json(
                &format!("/v1/sessions/{worker}/{verb}"),
                serde_json::json!({}),
            )
            .await;
        assert_eq!(status, 200, "{verb}: {body}");
        let (_, body) = gateway.get_json(&archived).await;
        let found = body["tasks"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["session"] == worker.as_str()));
        assert_eq!(found, listed, "{verb}: {body}");
    }

    gateway.stop().await;
}
