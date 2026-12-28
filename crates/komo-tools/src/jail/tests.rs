use std::path::{Path, PathBuf};
use std::sync::Arc;

use komo_kernel::traits::Tool;
use komo_kernel::types::tool::{ToolContext, ToolError};

use super::*;
use crate::tools::test_support::{context, writer};
use crate::tools::{BashTool, EditTool, ReadTool};

struct Fixture {
    _dir: tempfile::TempDir,
    data: PathBuf,
    root: PathBuf,
    ctx: ToolContext,
}

/// 数据目录里有密钥、有两份代码副本，会话在第一份里。
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let data = std::fs::canonicalize(dir.path()).unwrap();
    std::fs::write(data.join(".env"), "KEY=secret").unwrap();
    for name in ["w-1", "w-2"] {
        let root = data.join(WORKTREES).join(name);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), format!("{name}\n")).unwrap();
    }
    let root = data.join(WORKTREES).join("w-1");
    let ctx = context(&root);
    Fixture {
        _dir: dir,
        data,
        root,
        ctx,
    }
}

fn jails(data: &Path, bwrap: fn() -> Option<PathBuf>) -> Jails {
    let data_dir = data.to_path_buf();
    let settings = move || JailSettings {
        enabled: true,
        data_dir: data_dir.clone(),
        memory_mib: 0,
        cpus: 0,
    };
    Jails {
        bwrap,
        ..Jails::new(settings)
    }
}

/// 这台机器上 bwrap 能用才跑；CI 的机器没有时跳过。
async fn real_jails(data: &Path) -> Option<Jails> {
    let jails = jails(data, find_bwrap);
    match jails.check().await {
        Ok(()) => Some(jails),
        Err(error) => {
            eprintln!("跳过：{error}");
            None
        }
    }
}

async fn run(
    tool: &dyn Tool,
    ctx: &ToolContext,
    args: serde_json::Value,
) -> Result<String, ToolError> {
    let plan = tool.prepare(args, ctx).await?;
    let output = tool.execute(plan, ctx, &mut writer(ctx)).await?;
    Ok(output.preview.unwrap_or_default())
}

async fn bash(jails: &Jails, ctx: &ToolContext, command: &str) -> Result<String, ToolError> {
    let tool = BashTool::new()
        .with_komo_home(PathBuf::from("/komo-home"))
        .jailing(jails.clone());
    run(&tool, ctx, serde_json::json!({ "command": command })).await
}

#[tokio::test]
async fn a_task_sees_its_own_copy_and_nothing_else_of_the_machine() {
    let f = fixture();
    let Some(jails) = real_jails(&f.data).await else {
        return;
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let data = f.data.display();
    let script = format!(
        "echo new > b.txt && echo kept > ~/kept && echo wrote
         cat {data}/.env || echo no-env
         cat {data}/worktrees/w-2/a.txt || echo no-sibling
         ls {data}/sandboxes/w-1
         touch /usr/x /etc/x || echo read-only
         (exec 3<>/dev/tcp/127.0.0.1/{port}) || echo no-net
         env | grep -c KOMO_
         ls /proc | grep -c '^[0-9]'"
    );
    let text = bash(&jails, &f.ctx, &script).await.unwrap();
    for part in ["wrote", "no-env", "no-sibling", "read-only", "no-net"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("secret"), "{text}");
    assert!(!text.contains("source.json"), "{text}");
    assert_eq!(
        std::fs::read_to_string(f.root.join("b.txt")).unwrap(),
        "new\n"
    );

    // 家目录跨命令保留；会话的目录在副本里时，`cwd` 指到别的任务也还是在自己的沙箱里。
    let text = bash(&jails, &f.ctx, "cat ~/kept").await.unwrap();
    assert!(text.contains("kept"), "{text}");
    let tool = BashTool::new().jailing(jails.clone());
    let sibling = f.data.join("worktrees/w-2");
    let args = serde_json::json!({ "command": "cat a.txt", "cwd": sibling });
    let text = run(&tool, &f.ctx, args).await.unwrap();
    assert!(!text.starts_with("exit=0"), "{text}");
}

/// 沙箱起不来就报错，命令一个字没跑；别的目录照旧。
#[tokio::test]
async fn a_task_is_never_run_outside_the_sandbox_when_it_cannot_start() {
    let f = fixture();
    let missing = jails(&f.data, || None);
    let error = bash(&missing, &f.ctx, "touch ran").await.unwrap_err();
    assert!(error.to_string().contains("bwrap"), "{error}");
    assert!(missing.check().await.is_err());

    let broken = jails(&f.data, || Some("/bin/false".into()));
    assert!(broken.check().await.unwrap_err().contains("起不来"));
    let text = bash(&broken, &f.ctx, "touch ran").await.unwrap();
    assert!(!text.starts_with("exit=0"), "{text}");
    assert!(!f.root.join("ran").exists());

    let elsewhere = tempfile::tempdir().unwrap();
    let text = bash(&missing, &context(elsewhere.path()), "echo plain").await;
    assert!(text.unwrap().contains("plain"));
}

#[tokio::test]
async fn read_and_edit_stay_inside_the_copy() {
    let f = fixture();
    let jails = jails(&f.data, || Some("/bin/true".into()));
    let read = Confined::new(Arc::new(ReadTool::new()), jails.clone());
    let edit = Confined::new(Arc::new(EditTool::new()), jails);
    std::os::unix::fs::symlink(f.data.join(".env"), f.root.join("link")).unwrap();

    let path = |path: &Path| serde_json::json!({ "path": path });
    let text = run(&read, &f.ctx, serde_json::json!({ "path": "a.txt" })).await;
    assert!(text.unwrap().contains("w-1"));
    for outside in [
        f.data.join(".env"),
        f.root.join("link"),
        f.root.join("../w-2/a.txt"),
        f.data.join("sandboxes/w-1/source.json"),
    ] {
        let error = run(&read, &f.ctx, path(&outside)).await.unwrap_err();
        assert!(matches!(error, ToolError::Denied { .. }), "{error}");
    }
    let change =
        |path: &str| serde_json::json!({ "path": path, "match_text": "w-", "replace_text": "x-" });
    run(&edit, &f.ctx, change("a.txt")).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(f.root.join("a.txt")).unwrap(),
        "x-1\n"
    );
    let error = run(&edit, &f.ctx, change("../w-2/a.txt"))
        .await
        .unwrap_err();
    assert!(matches!(error, ToolError::Denied { .. }), "{error}");

    // 计划开好之后目标被换成符号链接：执行时发现，不读。
    let args = serde_json::json!({ "path": "a.txt" });
    let plan = read.prepare(args, &f.ctx).await.unwrap();
    std::fs::remove_file(f.root.join("a.txt")).unwrap();
    std::os::unix::fs::symlink(f.data.join(".env"), f.root.join("a.txt")).unwrap();
    assert!(
        read.execute(plan, &f.ctx, &mut writer(&f.ctx))
            .await
            .is_err()
    );
}

#[test]
fn limits_become_a_systemd_scope() {
    let none = Limits {
        memory_mib: 0,
        cpus: 0,
    };
    assert!(none.prefix().is_empty());
    let args = Limits {
        memory_mib: 2048,
        cpus: 2,
    }
    .prefix();
    for wanted in [
        "--scope",
        "--property=MemoryMax=2048M",
        "--property=CPUQuota=200%",
        "--property=TasksMax=1024",
    ] {
        assert!(args.iter().any(|arg| arg == wanted), "{args:?}");
    }
}
