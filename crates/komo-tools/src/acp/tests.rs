use std::sync::Mutex;

use super::*;
use crate::tools::test_support::{context, writer};

/// 命令里有 `no` 就叫停，其余允许；问过什么都记着。
#[derive(Default)]
struct Asked(Mutex<Vec<Permission>>);

#[async_trait]
impl Gate for Asked {
    async fn answer(&self, request: Permission) -> Answer {
        let refuse = request.command.as_deref().is_some_and(|c| c.contains("no"));
        self.0.lock().unwrap().push(request);
        if refuse {
            Answer::Stop("要问用户".into())
        } else {
            Answer::Allow
        }
    }
}

struct World {
    dir: tempfile::TempDir,
    launch: Launch,
    gate: Asked,
    seconds: u64,
}

impl World {
    fn new(flags: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake_agent.py");
        std::fs::write(&script, FAKE_AGENT).unwrap();
        let mut args = vec![script.display().to_string()];
        args.extend(flags.iter().map(|flag| (*flag).to_owned()));
        let launch = Launch {
            name: "fake".into(),
            command: "python3".into(),
            args,
            env: crate::tools::bash::base_environment(),
            register: None,
        };
        World {
            dir,
            launch,
            gate: Asked::default(),
            seconds: 30,
        }
    }

    fn turn(&self, session: Option<&str>, prompt: &str) -> Turn {
        Turn {
            cwd: self.dir.path().to_owned(),
            session: session.map(str::to_owned),
            prompt: prompt.into(),
            timeout: Duration::from_secs(self.seconds),
            setup: Setup::default(),
        }
    }

    async fn say(&self, session: Option<&str>, prompt: &str) -> Result<Outcome, AcpError> {
        let mut sink = writer(&context(self.dir.path()));
        run_turn(
            &self.launch,
            &self.turn(session, prompt),
            &self.gate,
            &mut sink,
        )
        .await
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
    }

    async fn child(&self) -> i32 {
        for _ in 0..400 {
            if let Ok(pid) = self.file("child.pid").parse() {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("它没起子进程");
    }
}

fn alive(pid: i32) -> bool {
    // SAFETY: 信号 0 只做存在性检查。
    unsafe { libc::kill(pid, 0) == 0 }
}

async fn gone(pid: i32) {
    for _ in 0..400 {
        if !alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{pid} 还在");
}

#[tokio::test]
async fn a_turn_collects_what_it_says_and_lets_allowed_work_happen_once() {
    let world = World::new(&[]);
    let outcome = world
        .say(None, "say hello\nrun echo hi > ran\nsay done")
        .await
        .unwrap();
    assert_eq!(outcome.ended, Ended::Done("end_turn".into()));
    assert_eq!(outcome.session, "s1");
    assert_eq!(outcome.text, "hello\n\ndone", "动过手之后另起一段");
    assert_eq!(world.file("ran"), "hi\n");
    assert!(
        world.file("agent.log").contains(r#""optionId":"yes""#),
        "选的是只允许这一次，不是以后都允许"
    );
}

#[tokio::test]
async fn a_refusal_cancels_the_turn_before_answering() {
    let world = World::new(&[]);
    let outcome = world.say(None, "run touch no\nsay went on").await.unwrap();
    assert_eq!(outcome.ended, Ended::Stopped("要问用户".into()));
    assert_eq!(outcome.text, "");
    assert!(!world.dir.path().join("no").exists());
    let log = world.file("agent.log");
    let cancel = log.find("session/cancel").expect("叫停了");
    let answer = log.find(r#""outcome":"cancelled""#).expect("答复了");
    assert!(cancel < answer, "{log}");
}

#[tokio::test]
async fn a_later_turn_goes_on_with_the_same_session() {
    for (flags, method) in [
        (&[][..], "session/resume"),
        (&["--load"][..], "session/load"),
    ] {
        let world = World::new(flags);
        let first = world.say(None, "say one").await.unwrap();
        let second = world.say(Some(&first.session), "recall").await.unwrap();
        assert_eq!(second.session, first.session);
        assert_eq!(second.text, "say one", "重放的旧话不算这一轮说的");
        assert!(world.file("agent.log").contains(method));
    }
    let error = World::new(&[]).say(Some("s9"), "say x").await.unwrap_err();
    assert!(matches!(&error, AcpError::SessionLost(m) if m.contains("no such session")));
}

#[tokio::test]
async fn a_turn_brings_its_persona_tools_and_model() {
    let setup = Setup {
        system: Some("you are komo".into()),
        model: Some("large".into()),
        server: Some(Server {
            name: "komo".into(),
            url: "http://127.0.0.1:1/mcp".into(),
            token: "secret".into(),
        }),
    };
    for (flag, chosen) in [
        ("--agy", "session/set_model"),
        ("--settings", "session/set_config_option"),
    ] {
        let world = World::new(&[flag]);
        let speak = async |session: Option<&str>, setup: &Setup| {
            let mut turn = world.turn(session, "say hi");
            turn.setup = setup.clone();
            let mut sink = writer(&context(world.dir.path()));
            run_turn(&world.launch, &turn, &world.gate, &mut sink).await
        };
        speak(None, &setup).await.unwrap();
        speak(Some("s1"), &setup).await.unwrap();
        let log = world.file("agent.log");
        assert_eq!(log.matches(chosen).count(), 2, "每次都要重新选：{log}");
        let agy = flag == "--agy";
        assert_eq!(
            log.matches("Bearer secret").count(),
            if agy { 2 } else { 0 }
        );
        assert_eq!(
            log.matches(r#""append":"you are komo""#).count(),
            if agy { 2 } else { 0 }
        );
        let written = log.matches("you are komo\\n\\n---").count();
        assert_eq!(
            written,
            if agy { 0 } else { 1 },
            "不会接的写在第一句话前面：{log}"
        );

        let unknown = Setup {
            model: Some("huge".into()),
            ..Setup::default()
        };
        let error = speak(None, &unknown).await.unwrap_err();
        assert!(
            matches!(&error, AcpError::NotStarted(m) if m.contains("没有 huge")),
            "{error}"
        );
        let models = check(&world.launch, world.dir.path()).await.unwrap();
        assert_eq!(models, ["small", "large"]);
    }
}

#[tokio::test]
async fn running_out_of_time_stops_it_and_everything_it_started() {
    let mut world = World::new(&[]);
    world.seconds = 2;
    let outcome = world.say(None, "say begun\nhang").await.unwrap();
    assert_eq!(outcome.ended, Ended::TimedOut);
    assert_eq!(outcome.text, "begun");
    gone(world.child().await).await;
}

#[tokio::test]
async fn dropping_the_call_leaves_nothing_running() {
    let world = World::new(&[]);
    let child = tokio::select! {
        outcome = world.say(None, "hang") => panic!("{outcome:?}"),
        child = world.child() => child,
    };
    gone(child).await;
}

#[tokio::test]
async fn failures_say_whether_the_work_may_have_started() {
    let error = World::new(&[]).say(None, "crash").await.unwrap_err();
    let AcpError::Interrupted { session, message } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(session, "s1");
    assert!(message.contains("boom"), "{message}");

    let error = World::new(&["--login"])
        .say(None, "say x")
        .await
        .unwrap_err();
    assert!(matches!(&error, AcpError::NotStarted(m) if m.contains("还没登录")));

    let mut world = World::new(&[]);
    world.launch.command = "no-such-agent".into();
    let error = world.say(None, "say x").await.unwrap_err();
    assert!(matches!(&error, AcpError::NotStarted(m) if m.contains("起不来")));
}

#[tokio::test]
async fn the_session_is_noted_before_any_work() {
    let world = World::new(&[]);
    let mut sink = writer(&context(world.dir.path()));
    let turn = world.turn(None, "run true\nsay done");
    run_turn(&world.launch, &turn, &world.gate, &mut sink)
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&sink.stdout), "done");
    assert_eq!(
        String::from_utf8_lossy(&sink.stderr),
        "[fake 会话 s1]\n· true\n",
        "中断之后靠这一行找回会话"
    );
    let asked = world.gate.0.lock().unwrap();
    assert_eq!(asked[0].command.as_deref(), Some("true"));
}

#[tokio::test]
async fn the_process_is_on_record_only_while_it_runs() {
    let mut world = World::new(&[]);
    let runtime = tempfile::tempdir().unwrap();
    let records = || {
        let text = |entry: std::fs::DirEntry| std::fs::read_to_string(entry.path()).ok();
        let files = std::fs::read_dir(runtime.path()).into_iter().flatten();
        files.flatten().filter_map(text).collect::<String>()
    };
    world.launch.register = Some(ChildRegistration {
        registry: std::sync::Arc::new(crate::recovery::ChildRegistry::new(runtime.path())),
        executor: komo_kernel::types::ids::ExecutorId::from_raw("exec-1"),
    });
    let child = tokio::select! {
        outcome = world.say(None, "hang") => panic!("{outcome:?}"),
        child = world.child() => {
            assert!(records().contains("ACP fake"), "{}", records());
            child
        }
    };
    gone(child).await;
    for _ in 0..400 {
        if !records().contains("ACP fake") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("收掉之后还登记着：{}", records());
}

#[tokio::test]
async fn checking_an_agent_says_what_is_wrong_without_giving_it_work() {
    let world = World::new(&[]);
    check(&world.launch, world.dir.path()).await.unwrap();
    assert!(!world.file("agent.log").contains("session/prompt"));

    let world = World::new(&["--login"]);
    let error = check(&world.launch, world.dir.path()).await.unwrap_err();
    assert!(error.to_string().contains("还没登录"), "{error}");

    let mut world = World::new(&[]);
    world.launch.args = vec!["-c".into(), "import sys; sys.exit('not an agent')".into()];
    let error = check(&world.launch, world.dir.path()).await.unwrap_err();
    assert!(error.to_string().contains("not an agent"), "{error}");
}

#[test]
fn a_command_line_splits_into_words_and_back() {
    let split = |line: &str| words(line).unwrap();
    assert_eq!(
        split("  npx  -y pkg@1 --acp "),
        ["npx", "-y", "pkg@1", "--acp"]
    );
    assert_eq!(
        split(r#"a "b c"d 'e\f' g\ h "\"" ''"#),
        ["a", "b cd", r"e\f", "g h", "\"", ""]
    );
    assert_eq!(split("  "), [""; 0]);
    assert!(words("a 'b").is_err() && words("a \\").is_err());
    let args = ["it's", "x y", "", "--ok"];
    assert_eq!(split(&line("/opt/my agent", &args))[1..], args);
}

#[test]
fn a_command_is_found_only_where_it_can_run() {
    let dir = tempfile::tempdir().unwrap();
    let (bin, other) = (dir.path().join("bin"), dir.path().join("other"));
    for at in [&bin, &other] {
        std::fs::create_dir(at).unwrap();
        std::fs::write(at.join("agy"), "").unwrap();
    }
    let run = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(other.join("agy"), run).unwrap();
    let dirs = || [bin.clone(), other.clone()].into_iter();
    assert_eq!(find_in("agy", dirs()), Some(other.join("agy")));
    assert_eq!(find_in("nope", dirs()), None);
    let full = |at: &Path| at.join("agy").display().to_string();
    assert_eq!(find_in(&full(&other), dirs()), Some(other.join("agy")));
    assert_eq!(find_in(&full(&bin), dirs()), None, "不能执行的不算");
}

#[test]
fn requests_are_read_whatever_the_agent_calls_its_fields() {
    let cwd = Path::new("/work");
    let agy = asked(
        &json!({
            "toolCallId": "c1", "kind": "execute", "title": "run",
            "rawInput": { "CommandLine": "git status", "Cwd": "sub" }
        }),
        cwd,
    );
    assert_eq!(agy.command.as_deref(), Some("git status"));
    assert_eq!(agy.cwd, Path::new("/work/sub"));

    let words =
        json!({ "kind": "execute", "rawInput": { "command": ["bash", "-lc", "git push"] } });
    assert_eq!(
        asked(&words, cwd).command.as_deref(),
        Some("bash -lc 'git push'")
    );

    let bare = json!({ "kind": "execute", "title": "rm -rf x" });
    assert_eq!(asked(&bare, cwd).command.as_deref(), Some("rm -rf x"));

    let edit = json!({
        "kind": "edit",
        "locations": [{ "path": "/work/a" }],
        "content": [{ "type": "diff", "path": "b", "newText": "" }, { "type": "content" }]
    });
    let edit = asked(&edit, cwd);
    assert_eq!(edit.paths, [Path::new("/work/a"), Path::new("/work/b")]);
    assert_eq!(edit.command, None);

    assert_eq!(asked(&json!({ "title": "?" }), cwd).kind, "other");
    assert_eq!(quote("it's"), r"'it'\''s'");
}
