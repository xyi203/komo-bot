//! 路径解析：模型给的那个字符串 → 计划里写的**真实路径**（§7.1）。
//!
//! 规则只看 [`PlanTarget::path`](komo_kernel::types::plan::PlanTarget::path)，所以
//! 这里必须把符号链接解析掉：一条指向 `/etc/shadow` 的链接放在 workspace 里，按字面
//! 前缀匹配是"根内"，按真实路径是"根外"，两个答案里只有后一个是安全的。
//!
//! 文件还不存在时 `canonicalize` 会失败，但写入一个新文件是正常动作，所以退回到
//! "解析最近的已存在祖先，再把剩下的段接回去"——祖先里的链接照样解析掉，只有还不
//! 存在的那几段是字面的，它们也确实还没有链接可言。

use std::path::{Component, Path, PathBuf};

use komo_kernel::types::tool::ToolError;

/// 把模型给的路径按 `cwd` 解析成绝对路径（还没解析符号链接）。
pub fn absolute(raw: &str, cwd: &Path) -> Result<PathBuf, ToolError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(ToolError::InvalidArguments {
            message: "path 不能是空串".into(),
        });
    }
    let path = Path::new(raw);
    Ok(if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    })
}

/// 真实路径：符号链接解析后的绝对路径。不存在的尾段按字面保留。
pub fn real_path(path: &Path) -> Result<PathBuf, ToolError> {
    // 先去掉中间与尾部的 `.`（`a/.`、`a/` 就是 `a`）：指向文件的链接后面跟 `/.` 时
    // `canonicalize` 报 ENOTDIR，下面的回退会把链接名原样接在父目录后面，留下一个没解析的链接。
    let normalized: PathBuf = path.components().collect();
    let path: &Path = &normalized;
    match std::fs::canonicalize(path) {
        Ok(real) => Ok(real),
        Err(_) => {
            // 找最近的已存在祖先。
            let mut missing: Vec<&std::ffi::OsStr> = Vec::new();
            let mut cursor = path;
            loop {
                let Some(parent) = cursor.parent() else {
                    // 一路到根都不存在：只好交出词法规范化的结果。
                    return Ok(lexical(path));
                };
                let Some(name) = cursor.file_name() else {
                    // `..` / `.` 结尾，词法规范化后重来一次。
                    let cleaned = lexical(path);
                    return if cleaned == path {
                        Ok(cleaned)
                    } else {
                        real_path(&cleaned)
                    };
                };
                missing.push(name);
                if let Ok(real) = std::fs::canonicalize(parent) {
                    let mut out = real;
                    for segment in missing.iter().rev() {
                        out.push(segment);
                    }
                    return Ok(out);
                }
                cursor = parent;
            }
        }
    }
}

/// 模型给的路径 → 真实路径，一步。
pub fn resolve(raw: &str, cwd: &Path) -> Result<PathBuf, ToolError> {
    real_path(&absolute(raw, cwd)?)
}

/// 一个**工作区根**：和 [`resolve`] 同一种口径的真实路径。
///
/// 根是配置里写的（`workspaces/`）或 Session 的 `workdir`，两者都"没解析过"；而规则
/// 比对的目标路径一定过 [`resolve`]。macOS 上 `/tmp`、`/var` 是指向 `/private/…` 的
/// 符号链接，于是根按字面停在 `/var/folders/…`、目标是 `/private/var/folders/…`，
/// 前缀匹配必然不成立——workspace 里的一次读取会被判成"范围外"去问人。**根也必须
/// 解析符号链接，否则两边的答案不在同一套坐标系里。**
pub fn real_root(path: &Path) -> PathBuf {
    real_path(path).unwrap_or_else(|_| lexical(path))
}

/// 打开一个**解析过的**真实路径，并核对打开的就是它：从解析到打开之间，路径上哪一段被换成了指向别处的
/// 符号链接，这里报错。只有 Linux 问得到描述符的真实路径，别的系统照常打开。
pub fn open_real(path: &Path) -> std::io::Result<std::fs::File> {
    let file = std::fs::File::open(path)?;
    match descriptor_path(&file) {
        Some(real) if real != path => Err(std::io::Error::other(format!(
            "它现在指向 {}，不读",
            real.display()
        ))),
        _ => Ok(file),
    }
}

/// 描述符打开的是哪个文件。打开之后被改名替换掉的，仍按打开时的路径算。
#[cfg(target_os = "linux")]
fn descriptor_path(file: &std::fs::File) -> Option<PathBuf> {
    let real = std::fs::read_link(handle_dir(file, Path::new(""))).ok()?;
    let text = real
        .to_str()
        .and_then(|text| text.strip_suffix(" (deleted)"));
    Some(text.map(PathBuf::from).unwrap_or(real))
}

#[cfg(not(target_os = "linux"))]
fn descriptor_path(_file: &std::fs::File) -> Option<PathBuf> {
    None
}

/// 经已经打开的目录描述符走的路径：目录之后被换成符号链接也还是原来那个。别的系统用 `parent` 本身。
#[cfg(target_os = "linux")]
pub fn handle_dir(dir: &std::fs::File, _parent: &Path) -> PathBuf {
    use std::os::fd::AsRawFd as _;
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

#[cfg(not(target_os = "linux"))]
pub fn handle_dir(_dir: &std::fs::File, parent: &Path) -> PathBuf {
    parent.to_path_buf()
}

/// 纯词法的 `.` / `..` 折叠。只在文件系统什么都答不上来时用。
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 解析之后被换成符号链接的路径，打开时认得出来。
    #[cfg(target_os = "linux")]
    #[test]
    fn opening_a_path_swapped_for_a_link_fails() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(root.join("a")).unwrap();
        std::fs::create_dir(root.join("b")).unwrap();
        std::fs::write(root.join("a/f"), "a").unwrap();
        std::fs::write(root.join("b/f"), "b").unwrap();
        assert!(open_real(&root.join("a/f")).is_ok());
        std::fs::remove_dir_all(root.join("a")).unwrap();
        std::os::unix::fs::symlink(root.join("b"), root.join("a")).unwrap();
        assert!(open_real(&root.join("a/f")).is_err());
    }

    #[test]
    fn a_relative_path_is_resolved_against_the_context_cwd() {
        let cwd = PathBuf::from("/home/u/ws");
        assert_eq!(
            absolute("src/main.rs", &cwd).unwrap(),
            PathBuf::from("/home/u/ws/src/main.rs")
        );
        assert_eq!(
            absolute("/etc/hosts", &cwd).unwrap(),
            PathBuf::from("/etc/hosts")
        );
    }

    #[test]
    fn an_empty_path_is_a_bad_argument_not_the_cwd() {
        assert!(matches!(
            absolute("  ", Path::new("/home/u")),
            Err(ToolError::InvalidArguments { .. })
        ));
    }

    #[test]
    fn a_symlink_resolves_to_what_it_points_at() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.txt");
        std::fs::write(&real, "hi").unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let resolved = real_path(&link).unwrap();
        assert_eq!(resolved, std::fs::canonicalize(&real).unwrap());
    }

    /// 规则比对的两边必须落在同一套坐标系里：根经符号链接写进来，目标也要能落进它。
    #[test]
    fn a_symlinked_root_still_contains_the_targets_resolved_under_it() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let root = real_root(&link);
        let target = resolve("notes.md", &link).unwrap();
        assert_eq!(root, std::fs::canonicalize(&real).unwrap());
        assert!(
            target.starts_with(&root),
            "{target:?} 落不进根 {root:?}——这就是 workspace 内部读取被判成范围外"
        );
    }

    /// 根还不存在时（Session 的 workdir 刚建、`workspaces/` 还没用）也照样是绝对的真实
    /// 路径：不存在的尾段按字面保留，存在的祖先照样解析。
    #[test]
    fn a_root_that_does_not_exist_yet_keeps_its_resolved_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let root = real_root(&link.join("not-yet").join("deeper"));
        assert_eq!(
            root,
            std::fs::canonicalize(&real)
                .unwrap()
                .join("not-yet")
                .join("deeper")
        );
    }

    #[test]
    fn a_file_that_does_not_exist_yet_keeps_its_name_on_a_resolved_parent() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a");
        std::fs::create_dir(&nested).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&nested, &link).unwrap();

        let resolved = real_path(&link.join("new.txt")).unwrap();
        assert_eq!(
            resolved,
            std::fs::canonicalize(&nested).unwrap().join("new.txt")
        );
    }

    #[test]
    fn dot_dot_does_not_survive_resolution() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        let resolved = real_path(&dir.path().join("a/../a/x.txt")).unwrap();
        assert_eq!(
            resolved,
            std::fs::canonicalize(dir.path().join("a"))
                .unwrap()
                .join("x.txt")
        );
    }
}

/// 路径解析的不变量（docs/invariants.md F-1）：在一棵带符号链接的真实目录树上，任意由
/// `.` / `..` / 链接 / 不存在的名字拼成的路径，解析结果没有 `.` / `..`、再解析一次不变；
/// 操作系统答得出的地方（路径本身存在，或者父目录存在——新建文件走的就是父目录）和
/// 操作系统的答案相同。保护名单按真实路径比对，所以经链接绕进 `sessions` 也会被拦。
#[cfg(test)]
mod props {
    use std::path::Component;

    use proptest::prelude::*;

    use super::*;
    use crate::tools::protect::Protected;

    const PARTS: &[&str] = &[
        ".", "..", "ws", "ln", "dbl", "sessions", "state.db", "new", "x",
    ];

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1000))]

        #[test]
        fn resolution_agrees_with_the_os_and_lands_protected_paths_in_the_list(
            parts in proptest::collection::vec(proptest::sample::select(PARTS), 1..7),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let home = std::fs::canonicalize(dir.path()).unwrap();
            std::fs::create_dir_all(home.join("sessions/x")).unwrap();
            std::fs::create_dir_all(home.join("ws")).unwrap();
            std::fs::write(home.join("state.db"), "").unwrap();
            std::os::unix::fs::symlink("../sessions", home.join("ws/ln")).unwrap();
            std::os::unix::fs::symlink("../state.db", home.join("ws/dbl")).unwrap();
            let protected = Protected::new(vec![home.join("sessions"), home.join("state.db")]);

            let raw = parts.join("/");
            let cwd = home.join("ws");
            let resolved = resolve(&raw, &cwd).unwrap();
            prop_assert!(resolved.is_absolute());
            prop_assert!(
                resolved.components().all(|c| !matches!(c, Component::CurDir | Component::ParentDir)),
                "{:?} 里还有 . / ..", resolved
            );
            prop_assert_eq!(&real_path(&resolved).unwrap(), &resolved, "再解析一次不变");

            // 和操作系统一样不认尾部与中间的 `.`（`a/./b`、`a/.` 就是 `a/b`、`a`）。
            let absolute: std::path::PathBuf = cwd.join(&raw).components().collect();
            let os_view = std::fs::canonicalize(&absolute).ok().or_else(|| {
                let name = absolute.file_name()?;
                Some(std::fs::canonicalize(absolute.parent()?).ok()?.join(name))
            });
            if let Some(os) = os_view {
                prop_assert_eq!(&resolved, &os, "{} 与操作系统的答案不同", raw);
                let inside = |root: &str| os.starts_with(home.join(root));
                if inside("sessions") || os == home.join("state.db") {
                    prop_assert!(protected.denies(&resolved), "{} → {:?} 没被拦", raw, resolved);
                }
            }
        }
    }
}

/// 反例（docs/invariants.md F-1）：指向文件的符号链接后面跟 `/.`（或 `/`），`canonicalize` 报
/// ENOTDIR，回退分支把父目录解析后把链接名原样接上——"真实路径"里留着一个没解析的链接。
/// read 按它判范围（在工作区里），实际读的是链接指向的工作区外文件。
#[cfg(test)]
mod counterexamples {
    use super::*;

    #[test]
    fn a_file_symlink_followed_by_a_dot_still_resolves_to_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(home.join("ws")).unwrap();
        std::fs::write(home.join("secret"), "x").unwrap();
        std::os::unix::fs::symlink("../secret", home.join("ws/link")).unwrap();
        for raw in ["link/.", "link/", "./link/."] {
            assert_eq!(
                resolve(raw, &home.join("ws")).unwrap(),
                home.join("secret"),
                "{raw}"
            );
        }
    }
}
