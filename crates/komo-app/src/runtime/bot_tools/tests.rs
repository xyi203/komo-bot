//! 走全流程：真的起一台 app，由脚本化的模型调工具。

use std::sync::Arc;

use serde_json::json;

use crate::test_support::harness::{Gw, Home};
use crate::test_support::{FakeLlm, call_round, text_round};

/// 在一个新对话里跑一轮，返回会话编号与每次工具调用交给模型的正文。
async fn run(gw: &Gw, llm: &Arc<FakeLlm>, key: &str) -> (String, Vec<String>) {
    let session = gw.open_session().await;
    let accepted = gw.submit(&session, key, "记得我喜欢爵士乐").await;
    gw.wait_terminal(&accepted.run).await;
    let inputs = std::mem::take(&mut *llm.inputs.lock().unwrap());
    let seen = inputs
        .iter()
        .map(|input| format!("{input:?}"))
        .filter(|input| input != "First")
        .collect();
    (session.to_string(), seen)
}

#[tokio::test]
async fn memory_lines_are_edited_together_and_read_back() {
    let home = Home::new();
    let memory = |args| call_round(1, "c", "memory", args);
    let llm = FakeLlm::new(vec![vec![
        memory(
            json!({ "action": "edit", "ops": [{ "add": "喜欢爵士乐" }, { "add": "住在杭州" }] }),
        ),
        memory(
            json!({ "action": "edit", "ops": [{ "replace": ["住在杭州", "住在上海"] }, { "forget": "没有这一行" }] }),
        ),
        memory(json!({ "action": "write", "topic": "music", "text": "# 音乐\n常听 Bill Evans" })),
        memory(json!({ "action": "read" })),
        memory(json!({ "action": "read", "topic": "music" })),
        text_round(6, "记住了"),
    ]]);
    let gw = home.start(llm.clone()).await;
    let (_, seen) = run(&gw, &llm, "k1").await;
    assert_eq!(seen.len(), 5, "{seen:?}");
    assert!(seen[0].contains("已记进 MEMORY.md"), "{seen:?}");
    assert!(seen[3].contains("喜欢爵士乐"), "{seen:?}");
    assert!(
        seen[3].contains("住在杭州") && !seen[3].contains("住在上海"),
        "一行对不上就整批不改：{seen:?}"
    );
    assert!(seen[3].contains("music"), "{seen:?}");
    assert!(seen[4].contains("常听 Bill Evans"), "{seen:?}");
    gw.stop().await;
}

#[tokio::test]
async fn an_old_conversation_is_found_and_read_in_full() {
    let home = Home::new();
    let llm = FakeLlm::new(vec![vec![text_round(1, "好的，爵士乐")]]);
    let gw = home.start(llm.clone()).await;
    let (old, _) = run(&gw, &llm, "k1").await;
    gw.stop().await;

    let llm = FakeLlm::new(vec![vec![
        call_round(
            1,
            "c1",
            "memory",
            json!({ "action": "search", "query": "爵士乐" }),
        ),
        call_round(
            2,
            "c2",
            "memory",
            json!({ "action": "read", "session": old, "query": "爵士乐" }),
        ),
        call_round(
            3,
            "c3",
            "memory",
            json!({ "action": "read", "session": "nope" }),
        ),
        call_round(
            4,
            "c4",
            "memory",
            json!({ "action": "read", "session": old, "topic": "music" }),
        ),
        text_round(5, "找到了"),
    ]]);
    let gw = home.start(llm.clone()).await;
    let (_, seen) = run(&gw, &llm, "k2").await;
    assert!(seen[0].contains(&old), "{seen:?}");
    assert!(
        seen[1].contains("记得我喜欢爵士乐") && seen[1].contains("好的，爵士乐"),
        "{seen:?}"
    );
    assert!(seen[2].contains("没有能读的会话"), "{seen:?}");
    assert!(seen[3].contains("不能混"), "{seen:?}");
    gw.stop().await;
}

#[tokio::test]
async fn text_copied_from_a_tool_result_is_not_written_as_memory() {
    let home = Home::new();
    let llm = FakeLlm::new(vec![vec![
        call_round(
            1,
            "c1",
            "memory",
            json!({ "action": "write", "topic": "x", "text": "[bash · 完成]\n正文" }),
        ),
        call_round(
            2,
            "c2",
            "memory",
            json!({ "action": "write", "topic": "soul", "text": "<!-- komo 生成 -->\n我是谁" }),
        ),
        call_round(3, "c3", "memory", json!({ "action": "nope" })),
        text_round(4, "好"),
    ]]);
    let gw = home.start(llm.clone()).await;
    let (_, seen) = run(&gw, &llm, "k1").await;
    assert!(seen[0].contains("没有写入"), "{seen:?}");
    assert!(seen[1].contains("没有写入"), "{seen:?}");
    assert!(seen[2].contains("api("), "报错要说去哪看签名：{seen:?}");
    gw.stop().await;
}

/// 每次调用单独一轮，都在同一个对话里：后一次用得上前一次返回的编号。
struct Talk {
    _home: Home,
    gw: Gw,
    llm: Arc<FakeLlm>,
    session: komo_kernel::types::ids::SessionId,
    turn: std::sync::atomic::AtomicU32,
}

impl Talk {
    async fn start() -> Talk {
        let home = Home::new();
        let llm = FakeLlm::new(vec![]);
        let gw = home.start(llm.clone()).await;
        let session = gw.open_session().await;
        Talk {
            _home: home,
            gw,
            llm,
            session,
            turn: Default::default(),
        }
    }

    /// 一轮里依次调这几次，返回每次交给模型的正文。
    async fn calls(&self, tool: &str, calls: Vec<serde_json::Value>) -> Vec<String> {
        let turn = self.turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut rounds: Vec<_> = calls
            .into_iter()
            .enumerate()
            .map(|(at, args)| call_round(at as u32 + 1, &format!("t{turn}c{at}"), tool, args))
            .collect();
        rounds.push(text_round(90, "好"));
        let said = format!("第 {turn} 轮");
        self.llm.when(&said, rounds);
        self.llm.inputs.lock().unwrap().clear();
        let accepted = self
            .gw
            .submit(
                &self.session,
                &format!("turn-{turn}"),
                &format!("第 {turn} 轮"),
            )
            .await;
        self.gw.wait_terminal(&accepted.run).await;
        let inputs = std::mem::take(&mut *self.llm.inputs.lock().unwrap());
        inputs
            .into_iter()
            .filter_map(|input| match input {
                komo_kernel::types::turn::RoundInput::ToolResults { results, .. } => {
                    results.into_iter().next()
                }
                _ => None,
            })
            .map(|result| {
                // 第一行是工具名、耗时与输出大小。
                let body = result
                    .content
                    .split_once('\n')
                    .map(|(_, body)| body.to_owned());
                body.unwrap_or(result.content)
            })
            .collect()
    }

    async fn call(&self, tool: &str, args: serde_json::Value) -> String {
        self.calls(tool, vec![args]).await.remove(0)
    }
}

/// 正文里第一个以 `prefix` 开头的编号。
fn id_in(text: &str, prefix: &str) -> String {
    let at = text
        .find(prefix)
        .unwrap_or_else(|| panic!("{prefix}：{text}"));
    text[at..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '#'))
        .collect()
}

#[tokio::test]
async fn an_item_goes_from_promise_to_question_to_done() {
    let talk = Talk::start().await;
    let added = talk
        .call(
            "item",
            json!({ "action": "add", "title": "修好部署脚本", "done_means": "CI 通过" }),
        )
        .await;
    let id = added
        .lines()
        .find_map(|line| line.split_once('@'))
        .map(|(id, _)| id.to_owned())
        .expect("回执里有编号");
    let list = talk.call("item", json!({ "action": "list" })).await;
    assert!(
        list.contains(&id) && list.contains("修好部署脚本"),
        "{list}"
    );

    let ask = json!({ "action": "ask", "id": id, "question": "用哪个分支？", "options": ["main", "dev"], "recommend": "main" });
    let asked = talk.calls("item", vec![ask.clone(), ask]).await;
    assert_eq!(asked[0], asked[1], "同一轮里一样的问题只问一次");
    let noted = talk
        .call(
            "item",
            json!({ "action": "comment", "id": id, "text": "先看日志" }),
        )
        .await;
    let show = talk
        .call("item", json!({ "action": "list", "id": id }))
        .await;
    assert!(
        show.contains("用哪个分支？") && show.contains("先看日志"),
        "{noted}\n{show}"
    );
    assert!(show.contains("#q1") && !show.contains("#q2"), "{show}");

    let mixed = talk
        .call("item", json!({ "action": "update", "id": id, "link": "https://example.com/pr/1", "title": "别的" }))
        .await;
    assert!(mixed.contains("一次 update 只改一样"), "{mixed}");
    let linked = talk
        .call(
            "item",
            json!({ "action": "update", "id": id, "link": "https://example.com/pr/1" }),
        )
        .await;
    assert!(linked.contains(&id), "{linked}");
    let done = talk
        .call(
            "item",
            json!({ "action": "update", "id": id, "status": "done", "checked": "CI 通过" }),
        )
        .await;
    assert!(done.contains(&id), "{done}");
    let open = talk.call("item", json!({ "action": "list" })).await;
    assert!(!open.contains("修好部署脚本"), "{open}");
    talk.gw.stop().await;
}

#[tokio::test]
async fn a_task_is_started_once_listed_and_stopped_by_its_handle() {
    let talk = Talk::start().await;
    let start = json!({ "action": "start", "title": "查日志", "prompt": "看看昨晚的日志" });
    let started = talk.calls("task", vec![start.clone(), start]).await;
    let handle = id_in(&started[0], "#");
    assert_eq!(handle, id_in(&started[1], "#"), "同一轮里一样的活只派一次");
    let list = talk
        .call("task", json!({ "action": "list", "all": true }))
        .await;
    assert!(list.contains(&handle) && list.contains("你派的"), "{list}");
    let show = talk
        .call("task", json!({ "action": "list", "id": handle }))
        .await;
    assert!(show.contains("查日志"), "{show}");
    let stopped = talk
        .call("task", json!({ "action": "stop", "id": handle }))
        .await;
    assert!(stopped.contains(&handle), "{stopped}");

    let scheduled = talk
        .call(
            "task",
            json!({ "action": "schedule", "after": "2h", "prompt": "看流水线" }),
        )
        .await;
    let wake = id_in(&scheduled, "#");
    let list = talk.call("task", json!({ "action": "list" })).await;
    assert!(list.contains("定时") && list.contains(&wake), "{list}");
    let show = talk
        .call("task", json!({ "action": "list", "id": wake }))
        .await;
    assert!(show.contains("看流水线"), "{show}");
    let removed = talk
        .call("task", json!({ "action": "stop", "id": wake }))
        .await;
    assert!(!removed.contains("没有"), "{removed}");
    let list = talk.call("task", json!({ "action": "list" })).await;
    assert!(!list.contains(&wake), "{list}");

    let me = crate::chat::sessions::task_handle(
        talk.gw
            .state()
            .core()
            .unwrap()
            .session(talk.session.as_str())
            .await
            .unwrap()
            .root_conversation,
    );
    let own = talk
        .call("task", json!({ "action": "stop", "id": me }))
        .await;
    assert!(own.contains("不是派出去的任务"), "{own}");
    talk.gw.stop().await;
}

#[tokio::test]
async fn notes_are_kept_and_old_entries_can_be_replaced() {
    let talk = Talk::start().await;
    let empty = talk.call("context", json!({ "action": "notes" })).await;
    assert!(empty.contains("还没有任务笔记"), "{empty}");
    talk.call(
        "context",
        json!({ "action": "notes", "write": { "goal": "修好部署" } }),
    )
    .await;
    let notes = talk.call("context", json!({ "action": "notes" })).await;
    assert!(notes.contains("修好部署"), "{notes}");
    let show = talk.call("context", json!({ "action": "show" })).await;
    assert!(show.contains("合计约"), "{show}");
    let unknown = talk
        .call("context", json!({ "action": "edit", "from": 999_999 }))
        .await;
    assert!(unknown.contains("不在你现在的上下文里"), "{unknown}");
    let secrets = talk.call("context", json!({ "action": "secrets" })).await;
    assert!(secrets.contains("没有能用的密钥"), "{secrets}");
    talk.gw.stop().await;
}

/// 模型实际的用法：在 codemode 脚本里查签名，再把几个工具串起来，后一步用前一步返回的编号。
#[tokio::test]
async fn a_script_looks_up_the_tools_and_chains_them() {
    let talk = Talk::start().await;
    let code = r#"
const signature = await api("item");
const added = await tools.item({ action: "add", title: "修好部署脚本", done_means: "CI 通过" });
const id = added.result.handle;
const [asked, noted] = await Promise.all([
  tools.item({ action: "ask", id, question: "用哪个分支？", options: ["main", "dev"] }),
  tools.memory({ action: "edit", ops: [{ add: "部署走 main 分支" }] }),
]);
let refused = "";
try { await tools.item({ action: "nope" }); } catch (e) { refused = e.message; }
const task = await tools.task({ action: "start", title: "看日志", prompt: "看昨晚的日志", item: id });
const list = await tools.task({ action: "list", id: task.result.handle });
text(JSON.stringify({
  signature: signature.includes("done_means") && signature.includes("options"),
  asked: asked.status, noted: noted.status, refused,
  listed: list.text.includes("看日志"),
  memory: (await tools.memory({ action: "read" })).text.includes("部署走 main 分支"),
}));
"#;
    let out = talk
        .call("codemode", json!({ "description": "试一遍", "code": code }))
        .await;
    for expected in [
        r#""signature":true"#,
        r#""asked":"completed""#,
        r#""noted":"completed""#,
        r#""listed":true"#,
        r#""memory":true"#,
        "用 api(",
    ] {
        assert!(out.contains(expected), "{expected}：{out}");
    }
    talk.gw.stop().await;
}
