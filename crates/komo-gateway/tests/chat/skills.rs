//! skills 与系统提示（`docs/lean.md` §4.2）：提示里**不再列目录行**，只说 skills 在哪几个目录，
//! 模型用 `read("skill://")` 列出、`read("skill://名字")` 读；这句话与整个系统提示一样钉到下一次 head。skills 管理接口
//! （`GET /v1/skills`、`PUT /v1/skills/{name}`）照旧。

use std::path::Path;
use std::sync::Arc;

use komo_kernel::types::ids::SessionId;
use komo_kernel::types::turn::LlmError;

use crate::harness::{FakeLlm, Gw, Home, config_toml, text_round};

/// 一个 `<root>/<name>/SKILL.md`。
fn write_skill(root: &Path, name: &str, front: &str, body: &str) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).expect("建 skill 目录");
    std::fs::write(dir.join("SKILL.md"), format!("---\n{front}---\n{body}")).expect("写 SKILL.md");
}

/// 配置里带上 skills 目录（config 里的相对路径按数据目录解析，这里给绝对的）。
fn config_with_skills(skill_dirs: &[&Path]) -> String {
    let dirs: Vec<String> = skill_dirs
        .iter()
        .map(|dir| format!("\"{}\"", dir.display()))
        .collect();
    config_toml(&format!("[paths]\nskill_dirs = [{}]\n", dirs.join(", ")))
}

/// 跑一句到终态，返回这一轮交给模型的系统提示。
async fn prompt_of(gw: &Gw, llm: &FakeLlm, session: &SessionId, text: &str, key: &str) -> String {
    let before = llm.turns();
    let run = gw.submit(session, key, text).await.run;
    gw.wait_terminal(&run).await;
    let requests = llm.requests.lock().expect("脚本模型");
    assert!(requests.len() > before, "这一轮没到模型：{requests:?}");
    requests[before].system_prompt.clone()
}

#[tokio::test]
async fn the_system_prompt_points_at_the_skills_dirs_without_listing_them() {
    let skills = tempfile::tempdir().expect("临时 skills 目录");
    write_skill(
        skills.path(),
        "pr-review",
        "name: pr-review\ndescription: 怎么审一个 PR\n",
        "第一步……\n",
    );

    let home = Home::with_config(&config_with_skills(&[skills.path()]));
    let llm = FakeLlm::finisher("看过了。");
    let gw = home.start(Arc::clone(&llm)).await;
    let session = gw.open_session().await;

    let prompt = prompt_of(&gw, &llm, &session, "审一下这个 PR", "skills-1").await;
    assert!(
        prompt.contains(&format!("skills 在 {}", skills.path().display()))
            || prompt.contains(&skills.path().display().to_string()),
        "目录的位置要在系统提示里，模型才找得到 SKILL.md：{prompt}"
    );
    assert!(
        !prompt.contains("pr-review") && !prompt.contains("Skills（"),
        "不列目录行：{prompt}"
    );
    assert!(prompt.contains("你是 komo"), "{prompt}");
}

/// 整个系统提示钉到下一次 head：Run 停在退避上时 skills 目录变了并重载，续跑那一段的系统提示仍与第一段逐字
/// 相同——否则 provider 的前缀缓存从系统提示起整段作废。同一会话里之后的 Run 也一样。
#[tokio::test]
async fn a_resumed_segment_keeps_the_system_prompt_it_was_accepted_with() {
    let skills = tempfile::tempdir().expect("临时 skills 目录");
    let home = Home::with_config(&config_with_skills(&[skills.path()]));
    // 第一段的回复没收齐（让出名额等退避），第二段才答完。
    let llm = FakeLlm::new(vec![
        vec![Err(LlmError::Incomplete)],
        vec![text_round(1, "看过了。")],
    ]);
    let gw = home.start(Arc::clone(&llm)).await;
    let session = gw.open_session().await;

    let run = gw.submit(&session, "skills-1", "审一下这个 PR").await.run;
    gw.wait_waiting(&run).await;
    write_skill(
        skills.path(),
        "log-diagnosis",
        "name: log-diagnosis\ndescription: 查日志\n",
        "……\n",
    );
    komo_gateway::reload::reload(gw.state())
        .await
        .expect("新配置装得上");
    gw.wait_terminal(&run).await;

    let (first, resumed) = {
        let requests = llm.requests.lock().expect("脚本模型");
        assert_eq!(requests.len(), 2, "退避到期之后再请求一次：{requests:?}");
        (
            requests[0].system_prompt.clone(),
            requests[1].system_prompt.clone(),
        )
    };
    assert_eq!(resumed, first);

    // 同一会话里的下一条 Run 仍是钉住的那份。
    let next = prompt_of(&gw, &llm, &session, "再看看", "skills-2").await;
    assert_eq!(next, first, "同一个 head 内系统提示逐字节不变");
}

/// `GET /v1/skills` 与 `PUT /v1/skills/{name}`（设置页的技能表）：来源与门控说明；开关落进 `skills-disabled.json`
/// （与 `komo skills disable` 同一个文件），重启后仍在，不删 SKILL.md；被关的从新会话的系统提示里消失；
/// 不存在的 skill 404。
#[tokio::test]
async fn the_skills_table_lists_sources_and_switches_persist() {
    let skills = tempfile::tempdir().expect("临时 skills 目录");
    write_skill(
        skills.path(),
        "pr-review",
        "name: pr-review\ndescription: 怎么审一个 PR\n",
        "第一步……\n",
    );
    let elsewhere = if std::env::consts::OS == "macos" {
        "linux"
    } else {
        "macos"
    };
    write_skill(
        skills.path(),
        "other-platform",
        &format!("name: other-platform\ndescription: 别的平台\nplatforms: [{elsewhere}]\n"),
        "x\n",
    );
    let home = Home::with_config(&config_with_skills(&[skills.path()]));
    let gw = home.start(FakeLlm::finisher("好")).await;

    let (status, body) = gw.get_json("/v1/skills").await;
    assert_eq!(status, 200, "{body}");
    let row = |body: &serde_json::Value, name: &str| {
        body["skills"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == name)
            .cloned()
            .unwrap_or_else(|| panic!("没有 {name}：{body}"))
    };
    let review = row(&body, "pr-review");
    assert_eq!(review["enabled"], true);
    assert_eq!(review["source"], "configured");
    assert_eq!(review["description"], "怎么审一个 PR");
    assert!(
        review
            .get("unavailable")
            .is_none_or(serde_json::Value::is_null),
        "{review}"
    );
    let other = row(&body, "other-platform");
    assert!(
        other["unavailable"].is_string(),
        "开着也进不了目录行要说原因：{other}"
    );

    // 关：响应与清单都是 false；停用名单落盘；文件还在；新会话的提示里没有它。
    let (status, body) = gw
        .request(
            reqwest::Method::PUT,
            "/v1/skills/pr-review",
            Some(serde_json::json!({"enabled": false})),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let after: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(row(&after, "pr-review")["enabled"], false);
    let disabled =
        std::fs::read_to_string(home.path().join("runtime/skills-disabled.json")).unwrap();
    assert!(disabled.contains("pr-review"), "{disabled}");
    assert!(
        skills.path().join("pr-review/SKILL.md").exists(),
        "不删文件"
    );
    let llm = FakeLlm::finisher("好");
    drop(gw);
    let gw = home.start(Arc::clone(&llm)).await;
    let (_, again) = gw.get_json("/v1/skills").await;
    assert_eq!(row(&again, "pr-review")["enabled"], false, "重启后仍关着");
    let session = gw.open_session().await;
    let prompt = prompt_of(&gw, &llm, &session, "你好", "k1").await;
    assert!(!prompt.contains("pr-review"), "{prompt}");

    // 开：回来；重复开幂等；没有的 skill 404。
    for _ in 0..2 {
        let (status, body) = gw
            .request(
                reqwest::Method::PUT,
                "/v1/skills/pr-review",
                Some(serde_json::json!({"enabled": true})),
            )
            .await;
        assert_eq!(status, 200, "{body}");
    }
    let (_, on) = gw.get_json("/v1/skills").await;
    assert_eq!(row(&on, "pr-review")["enabled"], true);
    let (status, body) = gw
        .request(
            reqwest::Method::PUT,
            "/v1/skills/ghost",
            Some(serde_json::json!({"enabled": false})),
        )
        .await;
    assert_eq!(status, 404, "{body}");
    gw.stop().await;
}
