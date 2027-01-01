//! 用户单独给一个 bot 的东西：技能（`{bot_dir}/skills/<名字>/SKILL.md`）与参考资料（`{bot_dir}/references/`）。
//! 都是普通文件，没有版本；只由网页写，bot 自己只能读（`{bot_dir}` 是只读根）。删 bot 时随目录一起移走。

use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};

use komo_kernel::protocol::http::{BotReference, BotSkill, BotSkillPutRequest};

use crate::agent::skills::{SkillRegistry, one_line};

/// 一份参考资料的上限，同网页的附件。
pub const REFERENCE_LIMIT: usize = 20 * 1024 * 1024;

/// 文件名的字节数上限（各家文件系统都是 255）。
const NAME_LIMIT: usize = 200;

pub fn skills_dir(bot_dir: &Path) -> PathBuf {
    bot_dir.join("skills")
}

pub fn references_dir(bot_dir: &Path) -> PathBuf {
    bot_dir.join("references")
}

pub fn skills(bot_dir: &Path) -> Vec<BotSkill> {
    let registry = SkillRegistry::new(vec![skills_dir(bot_dir)]);
    registry
        .list()
        .into_iter()
        .filter_map(|skill| {
            // 名字以目录为准：`skill://` 按目录名找
            let name = skill.path.parent()?.file_name()?.to_str()?.to_owned();
            Some(BotSkill {
                name,
                description: one_line(&skill.description),
                body: registry.inspect(&skill.name)?.body.trim_end().to_owned(),
            })
        })
        .collect()
}

/// 存一个技能；`create` 时同名的已经有了就是 `AlreadyExists`。
pub fn put_skill(bot_dir: &Path, name: &str, request: &BotSkillPutRequest) -> Result<()> {
    let plain = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_');
    if name.is_empty() || name.len() > NAME_LIMIT || !name.chars().all(plain) {
        return Err(invalid("技能的名字只能用文字、数字、- 和 _"));
    }
    let description = one_line(&request.description);
    let body = request.body.trim();
    if description.is_empty() || body.is_empty() {
        return Err(invalid("技能要写明什么时候用、怎么做"));
    }
    let dir = skills_dir(bot_dir).join(name);
    if request.create && dir.exists() {
        return Err(Error::new(
            ErrorKind::AlreadyExists,
            format!("已经有叫 {name} 的技能"),
        ));
    }
    std::fs::create_dir_all(&dir)?;
    // 说明用块标量写：里面的冒号、引号都不用转义
    let text = format!("---\nname: {name}\ndescription: |-\n  {description}\n---\n\n{body}\n");
    replace(&dir.join("SKILL.md"), text.as_bytes())
}

pub fn delete_skill(bot_dir: &Path, name: &str) -> Result<()> {
    std::fs::remove_dir_all(skills_dir(bot_dir).join(plain_name(name)?))
}

/// 按名字排；还没传过是空的。
pub fn references(bot_dir: &Path) -> Vec<BotReference> {
    let Ok(entries) = std::fs::read_dir(references_dir(bot_dir)) else {
        return Vec::new();
    };
    let mut files: Vec<BotReference> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            let meta = entry.metadata().ok()?;
            (meta.is_file() && !name.starts_with('.')).then(|| BotReference {
                name,
                size: meta.len(),
            })
        })
        .collect();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files
}

/// 存一份参考资料，同名的换成新的。
pub fn put_reference(bot_dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let name = plain_name(name)?;
    let dir = references_dir(bot_dir);
    std::fs::create_dir_all(&dir)?;
    replace(&dir.join(name), bytes)
}

pub fn delete_reference(bot_dir: &Path, name: &str) -> Result<()> {
    std::fs::remove_file(references_dir(bot_dir).join(plain_name(name)?))
}

/// 只许一段名字：拼出来的路径出不了那个目录，也不会是隐藏文件（写到一半的临时文件是隐藏的）。
fn plain_name(name: &str) -> Result<&str> {
    let bad = |c: char| matches!(c, '/' | '\\') || c.is_control();
    if name.is_empty() || name.len() > NAME_LIMIT || name.starts_with('.') || name.contains(bad) {
        return Err(invalid(format!("这个名字不能用：{name:?}")));
    }
    Ok(name)
}

/// 先写临时文件再改名：bot 不会读到写了一半的。
fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    let partial = path.with_file_name(format!(".{}.partial", uuid::Uuid::now_v7()));
    std::fs::write(&partial, bytes)?;
    std::fs::rename(&partial, path)
}

fn invalid(why: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidInput, why.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(description: &str, create: bool) -> BotSkillPutRequest {
        BotSkillPutRequest {
            description: description.into(),
            body: "第一步……\n\n---\n第二步\n".into(),
            create,
        }
    }

    #[test]
    fn a_skill_reads_back_what_was_written() {
        let dir = tempfile::tempdir().unwrap();
        for description in ["写周报: 用户说\"周报\"时", "> 引用", "- 一条", "'单引号'"]
        {
            put_skill(dir.path(), "周报", &skill(description, false)).unwrap();
            let all = skills(dir.path());
            assert_eq!(all.len(), 1);
            assert_eq!(all[0].name, "周报");
            assert_eq!(all[0].description, description);
            assert_eq!(all[0].body, "第一步……\n\n---\n第二步");
        }
        let taken = put_skill(dir.path(), "周报", &skill("x", true)).unwrap_err();
        assert_eq!(taken.kind(), ErrorKind::AlreadyExists);
        delete_skill(dir.path(), "周报").unwrap();
        assert!(skills(dir.path()).is_empty());
    }

    #[test]
    fn names_stay_inside_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("SOUL.md"), "x").unwrap();
        for name in [
            "",
            ".",
            "..",
            "../SOUL.md",
            "a/b",
            "a\\b",
            ".hidden",
            "a\nb",
        ] {
            assert!(put_reference(dir.path(), name, b"x").is_err(), "{name:?}");
            assert!(delete_reference(dir.path(), name).is_err(), "{name:?}");
            assert!(delete_skill(dir.path(), name).is_err(), "{name:?}");
            assert!(put_skill(dir.path(), name, &skill("x", true)).is_err());
        }
        assert!(dir.path().join("SOUL.md").exists());
    }

    #[test]
    fn a_reference_with_the_same_name_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        assert!(references(dir.path()).is_empty());
        put_reference(dir.path(), "b.md", b"1").unwrap();
        put_reference(dir.path(), "a 报价.pdf", b"22").unwrap();
        put_reference(dir.path(), "b.md", b"333").unwrap();
        let seen: Vec<_> = references(dir.path())
            .into_iter()
            .map(|file| (file.name, file.size))
            .collect();
        assert_eq!(seen, [("a 报价.pdf".to_owned(), 2), ("b.md".to_owned(), 3)]);
    }
}
