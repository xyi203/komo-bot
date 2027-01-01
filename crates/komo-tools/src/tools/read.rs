//! `read`：路径 + 读取范围，返回文本和文件版本；大文件截断并**明确显示未读范围**
//! （§4）。
//!
//! 截断不是"少给一点"，是"给一部分并说清楚少了哪一段"：一个把第 200 行当成文件末尾
//! 的模型，会自信地报告一个不存在的结论。
//!
//! `path` 除了本地路径，还认资源入口（只读，照 omp）：`skill://`、`artifact://` 进计划时是资源目标（逻辑
//! URI + 解析出来的真实目标），读法与本地路径相同；`tool://` 与两个列表入口是虚拟的，执行时从挂载点现算。拒绝（越权、没有会话目录）
//! 发生在 `prepare`——**不进计划就没有执行**。

use async_trait::async_trait;
use komo_kernel::projection::{DEFAULT_MODEL_RESULT_BYTES, MODEL_RESULT_LINES};
use komo_kernel::traits::{OutputWriter, Tool};
use komo_kernel::types::ids::OperationId;
use komo_kernel::types::plan::{
    ExecutionPlan, Operation, PlanTarget, PlanVersions, RecoveryMode, Replay, TargetAccess,
};
use komo_kernel::types::refs::ToolResultStatus;
use komo_kernel::types::resource::{ResourceUri, SKILL_FILE, ToolPart, output_file_path};
use komo_kernel::types::tool::{
    IMAGE_LIMIT_BYTES, ToolContext, ToolDefinition, ToolError, ToolImage, ToolOutput, image_mime,
};
use serde::{Deserialize, Serialize};

use super::{FileVersion, as_text, current, normalized, parse_args, plan_time};

/// 一次 `read` 最多交出多少字节的正文。超出就截断并报告未读范围。
///
/// 比 kernel 的单条结果上限（[`DEFAULT_MODEL_RESULT_BYTES`]）小一截：截断在这里按整行发生、
/// 带准确的未读行号，投影就不会再把它换成 2 KiB 预览——否则模型照着引用 `read` 回来，
/// 拿到的又是一份预览。
pub const DEFAULT_BYTE_LIMIT: u64 = 28 * 1024;
/// 不指定行数时最多给多少行。比投影的行数上限少一行：抬头占一行，不然读满默认行数的
/// 一段会被投影当成放不下、换成预览。
pub const DEFAULT_LINE_LIMIT: u64 = MODEL_RESULT_LINES as u64 - 1;

/// 模型给的参数。也认 pi 的 `offset` / `limit`（同样 1 起、同样是行数）；其他不认识的字段直接拒，
/// 免得写错的参数被悄悄丢掉、从第 1 行读起。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadArgs {
    pub path: String,
    /// 从第几行开始（1 起）。
    #[serde(default, alias = "offset", skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u64>,
    /// 最多读几行。
    #[serde(default, alias = "limit", skip_serializing_if = "Option::is_none")]
    pub line_count: Option<u64>,
    /// 图片：交给模型前缩到不宽于这么多像素（默认 [`crate::images::DEFAULT_IMAGE_WIDTH`]，0 = 原图）。
    #[serde(default, alias = "maxWidth", skip_serializing_if = "Option::is_none")]
    pub max_width: Option<u32>,
    /// 图片：只看其中一块（原图像素）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<crate::images::Crop>,
}

/// 交回模型的结构化结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadResult {
    pub path: String,
    pub version: FileVersion,
    pub start_line: u64,
    /// 这次实际读到的最后一行（含）。文件为空时等于 `start_line - 1`。
    pub end_line: u64,
    pub total_lines: u64,
    #[serde(default)]
    pub truncated: bool,
    /// 没读到的部分，逐段说明。截断时非空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unread: Vec<UnreadRange>,
    pub text: String,
}

/// 一段没有读到的范围。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnreadRange {
    pub from_line: u64,
    pub to_line: u64,
    pub reason: String,
}

#[derive(Debug)]
pub struct ReadTool {
    byte_limit: u64,
}

impl Default for ReadTool {
    /// `Default` 走和 [`ReadTool::new`] 同一条路——派生出来的 `byte_limit = 0`
    /// 会把每次读取都截成空的，那是一个安静到没人会发现的 bug。
    fn default() -> Self {
        Self::new()
    }
}

impl ReadTool {
    pub fn new() -> Self {
        Self {
            byte_limit: DEFAULT_BYTE_LIMIT,
        }
    }

    pub fn with_byte_limit(byte_limit: u64) -> Self {
        Self { byte_limit }
    }
}

#[async_trait]
impl Tool for ReadTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "read".into(),
            description: "读取一份文本：本地文件，或资源入口 skill:// / tool:// / artifact://。大文件会截断，并列出未读的行范围。\
                 PNG / JPEG / GIF / WebP 图片附在结果里给你看：宽于 1280 像素的默认缩到 1280 宽，看细节用 crop 裁一块，或 max_width: 0 看原图。"
                .into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "本地路径（相对路径按工作目录解析）；skill://（列 skills）、skill://<名字>[/文件]、tool://（列工具）、tool://<工具>[/doc|/schema]，或输出被截断时给出的 artifact:// 引用" },
                    "start_line": { "type": "integer", "minimum": 1, "description": "从第几行开始读，1 起" },
                    "line_count": { "type": "integer", "minimum": 1, "description": "最多读几行" },
                    "max_width": { "type": "integer", "minimum": 0, "description": "图片：缩到不宽于这么多像素再给你看，默认 1280，0 = 原图" },
                    "crop": {
                        "type": "object",
                        "description": "图片：只看其中一块（原图像素，左上角为原点）",
                        "properties": {
                            "x": { "type": "integer", "minimum": 0 },
                            "y": { "type": "integer", "minimum": 0 },
                            "width": { "type": "integer", "minimum": 1 },
                            "height": { "type": "integer", "minimum": 1 }
                        },
                        "required": ["x", "y", "width", "height"],
                        "additionalProperties": false
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        }
    }

    /// 读文件没有副作用：重启后重跑就是重新读一遍（§8.6）。
    fn replay(&self) -> Replay {
        Replay::Safe
    }

    async fn prepare(
        &self,
        args: serde_json::Value,
        ctx: &ToolContext,
    ) -> Result<ExecutionPlan, ToolError> {
        let args: ReadArgs = parse_args(args, "read")?;
        if args.start_line == Some(0) {
            return Err(ToolError::InvalidArguments {
                message: "start_line 从 1 起".into(),
            });
        }
        let target = target_of(&args.path, ctx)?;
        Ok(ExecutionPlan {
            operation_id: OperationId::new_at(plan_time()),
            source: ctx.source.clone(),
            tool: "read".into(),
            operation: Operation::ReadFile,
            run: Some(ctx.run.clone()),
            tool_call: Some(ctx.call.clone()),
            args: normalized(&args)?,
            cwd: Some(ctx.cwd.clone()),
            targets: vec![target],
            versions: PlanVersions::default(),
            // 普通文件读取可以安全重做；重做时记的是**这次**读到的内容和时间，
            // 不冒充重启前的观察（§8.6）。
            recovery: RecoveryMode::SafeReread,
        })
    }

    async fn execute(
        &self,
        plan: komo_kernel::types::plan::ExecutionPlan,
        _ctx: &ToolContext,
        // 文件工具不产生流式输出：结构化结果由 executor 发布。
        _sink: &mut dyn OutputWriter,
    ) -> Result<ToolOutput, ToolError> {
        let plan = &plan;
        let args: ReadArgs = parse_args(plan.args.clone(), "read")?;
        let target = plan.targets.first().ok_or_else(|| ToolError::Failed {
            message: "计划里没有目标".into(),
        })?;

        if let Some(uri) = target.uri().filter(|uri| uri.is_virtual()) {
            let text = virtual_text(uri, _ctx)?;
            let version = FileVersion::of(text.as_bytes(), None);
            let result = slice(&text, &version, &args, self.byte_limit, &uri.to_string());
            let preview = preview_of(&result);
            return Ok(ToolOutput {
                status: ToolResultStatus::Completed,
                result: serde_json::to_value(&result).map_err(|error| ToolError::Failed {
                    message: error.to_string(),
                })?,
                exit_code: None,
                artifacts: vec![],
                images: vec![],
                preview: Some(preview),
            });
        }
        let path = target.path().ok_or_else(|| ToolError::Failed {
            message: format!("{target} 没有磁盘目标"),
        })?;
        let inherited = target.uri().and_then(|_| {
            _ctx.mounts
                .inherited
                .values()
                .find(|(source, _)| source == path)
        });
        if inherited.is_some() && path.canonicalize().as_deref().ok() != Some(path) {
            return Err(ToolError::Failed {
                message: format!("{target} 的父会话文件已失效"),
            });
        }
        let Some((bytes, version)) = current(path)? else {
            return Err(ToolError::Failed {
                message: missing_message(target),
            });
        };
        if let Some((_, Some(hash))) = inherited
            && version.hash.as_str() != hash
        {
            return Err(ToolError::Failed {
                message: format!("{target} 的父会话文件校验失败"),
            });
        }
        // 抬头与截断提示：资源印**逻辑入口**（模型给的就是它），本地路径印的还是
        // 模型给的那个字符串——解析出来的绝对路径不是它要的那份观察（§8.3）。
        let display = match target.uri() {
            Some(uri) => uri.to_string(),
            None => args.path.clone(),
        };
        if let Some(mime) = image_mime(&bytes) {
            let max_width = args.max_width.unwrap_or(crate::images::DEFAULT_IMAGE_WIDTH);
            return image_output(display, mime, bytes, &version, max_width, args.crop).await;
        }
        let text = as_text(bytes, path)?;
        let result = slice(&text, &version, &args, self.byte_limit, &display);
        let preview = preview_of(&result);
        Ok(ToolOutput {
            status: ToolResultStatus::Completed,
            result: serde_json::to_value(&result).map_err(|error| ToolError::Failed {
                message: error.to_string(),
            })?,
            exit_code: None,
            artifacts: vec![],
            images: vec![],
            preview: Some(preview),
        })
    }
}

/// 读到的是一张图片：整张交给执行器附在结果里，正文只说它是什么。行范围对图片没有意义，忽略。
/// 超过上限的先缩小（[`crate::images::fit`]），缩不下来才失败，告诉模型怎么办。
async fn image_output(
    display: String,
    mime: &str,
    bytes: Vec<u8>,
    version: &FileVersion,
    max_width: u32,
    crop: Option<crate::images::Crop>,
) -> Result<ToolOutput, ToolError> {
    let original = bytes.len();
    let viewed = crate::images::view(
        ToolImage {
            mime: mime.to_string(),
            bytes,
        },
        max_width,
        crop,
    )
    .await
    .map_err(|reason| ToolError::Failed {
        message: match crop {
            Some(_) => format!("{display} 裁不出这一块：{reason}"),
            None => format!(
                "{display} 是一张 {mime} 图片，{original} 字节，超过可以交给模型的上限 {IMAGE_LIMIT_BYTES} 字节，\
                 自动缩小也没成（{reason}）。先裁剪或转换成更小的图再读"
            ),
        },
    })?;
    let image = viewed.image;
    let mut preview = format!(
        "{display} 是一张 {mime} 图片，{original} 字节 · 版本 {}",
        version.shown()
    );
    let mut result = serde_json::json!({
        "path": display,
        "version": version,
        "mime": mime,
        "bytes": original,
    });
    if let Some((width, height)) = viewed.original {
        result["width"] = serde_json::json!(width);
        result["height"] = serde_json::json!(height);
        preview.push_str(&format!("，{width}×{height}"));
    }
    if let Some((width, height)) = viewed.sent {
        let how = match crop {
            Some(crop) => format!("裁出 ({}, {}) 起的一块", crop.x, crop.y),
            None => "缩小".into(),
        };
        preview.push_str(&format!(
            "（{how}，{width}×{height}、{} 字节的 {} 交给模型；看细节用 crop 裁一块，或 max_width: 0 看原图）",
            image.bytes.len(),
            image.mime
        ));
        result["sent"] = serde_json::json!({ "mime": image.mime, "bytes": image.bytes.len(), "width": width, "height": height });
    } else if image.bytes.len() != original {
        preview.push_str(&format!(
            "（超过上限，已缩成 {} 字节的 {} 交给模型）",
            image.bytes.len(),
            image.mime
        ));
        result["sent"] = serde_json::json!({ "mime": image.mime, "bytes": image.bytes.len() });
    }
    Ok(ToolOutput {
        status: ToolResultStatus::Completed,
        result,
        exit_code: None,
        artifacts: vec![],
        images: vec![image],
        preview: Some(preview),
    })
}

/// 这次读取触及的目标。
///
/// 本地路径照旧（符号链接解析掉，规则只看这个）；`artifact://` 把**逻辑 URI 与真实目标**都放进
/// 计划（给人看前者、核对与回放看后者）。含 `://` 却解析不出来的字符串**不退回本地路径**——
/// 那是把一次想跳出会话目录的尝试读成一次普通读取。
fn target_of(raw: &str, ctx: &ToolContext) -> Result<PlanTarget, ToolError> {
    let raw = raw.trim();
    if !raw.contains("://") {
        let path = super::paths::resolve(raw, &ctx.cwd)?;
        return Ok(PlanTarget::local(path, TargetAccess::Read));
    }
    let uri = ResourceUri::parse(raw).map_err(|why| ToolError::Failed {
        message: format!(
            "{raw} 看着像资源 URI（里面有 ://），但它不成立：{why}。本地路径里不该出现 ://；\
             资源入口有 skill://、tool://、artifact://"
        ),
    })?;
    let (root, path) = match &uri {
        ResourceUri::SkillRoot | ResourceUri::ToolRoot => {
            return Ok(PlanTarget::resource(uri, None, TargetAccess::Read));
        }
        ResourceUri::Tool { name, .. } => {
            if !ctx.mounts.tools.contains_key(name) {
                return Err(ToolError::Failed {
                    message: format!("{uri}：这次没有叫 {name} 的工具，read(\"tool://\") 看有哪些"),
                });
            }
            return Ok(PlanTarget::resource(uri, None, TargetAccess::Read));
        }
        ResourceUri::Skill { path, .. } | ResourceUri::ArtifactFile { path }
            if path.contains('\\') =>
        {
            return Err(ToolError::Failed {
                message: format!("{uri} 的路径段不许有反斜杠"),
            });
        }
        ResourceUri::Skill { name, path } => {
            let root = ctx
                .mounts
                .skill_dirs
                .iter()
                .map(|dir| dir.join(name))
                .find(|dir| dir.is_dir())
                .ok_or_else(|| ToolError::Failed {
                    message: format!("{uri}：没有叫 {name} 的 skill，read(\"skill://\") 看有哪些"),
                })?;
            if ctx.mounts.skills_off.contains(&root) {
                return Err(ToolError::Failed {
                    message: format!("{uri}：用户把 {name} 这个 skill 关掉了，不要用它"),
                });
            }
            let path = root.join(path);
            (root, path)
        }
        ResourceUri::ArtifactFile { path } => {
            let root = session_root(&uri, ctx)?.join("artifacts");
            let path = root.join(path);
            (root, path)
        }
        ResourceUri::Output { .. } => {
            let session = session_root(&uri, ctx)?;
            let path = output_file_path(session, &uri).ok_or_else(|| ToolError::Failed {
                message: format!("{uri} 算不出落盘位置"),
            })?;
            (session.join("tool-output"), path)
        }
    };
    if matches!(
        uri,
        ResourceUri::Output { .. } | ResourceUri::ArtifactFile { .. }
    ) && let Ok(relative) = path.strip_prefix(session_root(&uri, ctx)?)
        && let Some((source, _)) = ctx.mounts.inherited.get(relative)
        && !path.exists()
    {
        if source.canonicalize().as_ref().ok() != Some(source) || !source.is_file() {
            return Err(ToolError::Failed {
                message: format!("{uri} 的父会话文件已失效"),
            });
        }
        return Ok(PlanTarget::resource(
            uri,
            Some(source.clone()),
            TargetAccess::Read,
        ));
    }
    let root = super::paths::real_root(&root);
    let resolved = super::paths::real_root(&path);
    if !resolved.starts_with(&root) {
        return Err(ToolError::Failed {
            message: format!(
                "{uri} 解析之后落在 {}，已经跳出 {} 了；指向挂载点之外的链接一律拒绝，\
                 要读那份内容请给它绝对路径",
                resolved.display(),
                root.display()
            ),
        });
    }
    Ok(PlanTarget::resource(
        uri,
        Some(resolved),
        TargetAccess::Read,
    ))
}

/// artifact:// 要这个会话的内容目录。
fn session_root<'a>(
    uri: &ResourceUri,
    ctx: &'a ToolContext,
) -> Result<&'a std::path::Path, ToolError> {
    ctx.mounts
        .session_root
        .as_deref()
        .ok_or_else(|| ToolError::Failed {
            message: format!("{uri} 要这个会话的内容目录，而这次运行没有"),
        })
}

/// 虚拟入口（skill://、tool://、tool://<工具>/…）的正文：执行那一刻从挂载点现算。
fn virtual_text(uri: &ResourceUri, ctx: &ToolContext) -> Result<String, ToolError> {
    match uri {
        ResourceUri::SkillRoot => {
            let mut seen = std::collections::BTreeSet::new();
            let mut lines = Vec::new();
            for dir in &ctx.mounts.skill_dirs {
                let Ok(entries) = std::fs::read_dir(dir) else {
                    continue;
                };
                let mut names: Vec<String> = entries
                    .filter_map(|entry| entry.ok())
                    .filter(|entry| entry.path().join(SKILL_FILE).is_file())
                    .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
                    .collect();
                names.sort();
                for name in names {
                    if !seen.insert(name.clone())
                        || ctx.mounts.skills_off.contains(&dir.join(&name))
                    {
                        continue;
                    }
                    let text = std::fs::read_to_string(dir.join(&name).join(SKILL_FILE))
                        .unwrap_or_default();
                    let summary = skill_summary(&text);
                    lines.push(if summary.is_empty() {
                        format!("skill://{name}")
                    } else {
                        format!("skill://{name} — {summary}")
                    });
                }
            }
            if lines.is_empty() {
                return Ok("没有 skill。".into());
            }
            Ok(format!(
                "read(\"skill://<名字>\") 读它的 SKILL.md，skill://<名字>/<文件> 读同目录的其他文件。\n{}",
                lines.join("\n")
            ))
        }
        ResourceUri::ToolRoot => {
            let lines: Vec<String> = ctx
                .mounts
                .tools
                .iter()
                .map(|(name, tool)| format!("tool://{name} — {}", tool.summary))
                .collect();
            if lines.is_empty() {
                return Ok("这次没有可列的工具。".into());
            }
            Ok(format!(
                "read(\"tool://<工具>\") 读完整说明，tool://<工具>/schema 读参数 schema；外部服务的签名用脚本里的 api()。\n{}",
                lines.join("\n")
            ))
        }
        ResourceUri::Tool { name, part } => {
            let tool = ctx
                .mounts
                .tools
                .get(name)
                .ok_or_else(|| ToolError::Failed {
                    message: format!("{uri}：这次没有叫 {name} 的工具，read(\"tool://\") 看有哪些"),
                })?;
            Ok(match part {
                ToolPart::Doc => tool.doc.clone(),
                ToolPart::Schema => serde_json::to_string_pretty(&tool.schema).unwrap_or_default(),
            })
        }
        _ => Err(ToolError::Failed {
            message: format!("{uri} 不是虚拟入口"),
        }),
    }
}

/// SKILL.md frontmatter 里的 description（单行，或 `>` / `|` 起头的块标量折成一行），没有就空；200 字封顶。
fn skill_summary(text: &str) -> String {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return String::new();
    }
    while let Some(line) = lines.next() {
        let line = line.trim();
        if line == "---" {
            break;
        }
        if let Some(value) = line.strip_prefix("description:") {
            let value = value.trim().trim_matches('"').trim_matches('\'');
            let block = matches!(value, ">" | ">-" | ">+" | "|" | "|-" | "|+").then(|| {
                lines
                    .take_while(|line| line.trim().is_empty() || line.starts_with([' ', '\t']))
                    .flat_map(str::split_whitespace)
                    .collect::<Vec<_>>()
                    .join(" ")
            });
            let value = block.as_deref().unwrap_or(value);
            let mut summary: String = value.chars().take(200).collect();
            if value.chars().count() > 200 {
                summary.push('…');
            }
            return summary;
        }
    }
    String::new()
}

/// 读到的东西不在盘上。资源那条要把"这个入口在本会话里没有对应的落盘"说清楚——它和
/// "文件名叫错了"是两件事。
fn missing_message(target: &PlanTarget) -> String {
    match (target.uri(), target.path()) {
        (Some(uri), Some(path)) => format!(
            "{uri} 在本会话里没有对应的文件（{} 不存在）",
            path.display()
        ),
        (_, Some(path)) => format!("{} 不存在", path.display()),
        (Some(uri), None) => format!("{uri} 没有磁盘目标"),
        (None, None) => "计划里没有目标".into(),
    }
}

/// 按行切一段，再按字节上限收一次口。
fn slice(
    text: &str,
    version: &FileVersion,
    args: &ReadArgs,
    byte_limit: u64,
    display_path: &str,
) -> ReadResult {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let total_lines = lines.len() as u64;
    let start_line = args.start_line.unwrap_or(1).max(1);
    let wanted = args.line_count.unwrap_or(DEFAULT_LINE_LIMIT);

    let mut unread = Vec::new();
    if start_line > 1 {
        unread.push(UnreadRange {
            from_line: 1,
            to_line: (start_line - 1).min(total_lines),
            reason: "start_line 之前".into(),
        });
    }

    let first = (start_line - 1).min(total_lines) as usize;
    let mut taken = String::new();
    let mut end_line = start_line - 1;
    let mut truncated = false;
    for (offset, line) in lines[first..].iter().enumerate() {
        if offset as u64 >= wanted {
            truncated = true;
            break;
        }
        if taken.len() as u64 + line.len() as u64 > byte_limit && !taken.is_empty() {
            truncated = true;
            break;
        }
        taken.push_str(line);
        end_line = start_line + offset as u64;
    }

    if end_line < total_lines {
        truncated = true;
        unread.push(UnreadRange {
            from_line: end_line + 1,
            to_line: total_lines,
            reason: if end_line + 1 == start_line {
                "起始行已越过文件末尾".into()
            } else {
                "超出本次读取的行数或字节上限".into()
            },
        });
    }

    ReadResult {
        path: display_path.to_string(),
        version: version.clone(),
        start_line,
        end_line,
        total_lines,
        truncated,
        unread,
        text: taken,
    }
}

/// 一次 `read` 交给模型多少正文（含抬头）。
///
/// JSONL 保存完整结构化结果；模型能看到多少由投影层按 `model_result_bytes` 决定。这里
/// 比投影上限留出 1 KiB 给投影自己的抬头，默认读出来的一段（[`DEFAULT_BYTE_LIMIT`]）总能
/// 原样过投影。
pub const PREVIEW_BYTES: usize = DEFAULT_MODEL_RESULT_BYTES - 1024;

fn preview_of(result: &ReadResult) -> String {
    let header = if result.truncated {
        let ranges: Vec<String> = result
            .unread
            .iter()
            .map(|range| format!("{}–{}", range.from_line, range.to_line))
            .collect();
        format!(
            "{} 行 {}–{}（共 {} 行，未读 {}）",
            result.path,
            result.start_line,
            result.end_line,
            result.total_lines,
            ranges.join("、")
        )
    } else {
        format!("{} 共 {} 行", result.path, result.total_lines)
    };
    // 覆盖写要抄的就是这一串（`write` 的 `expected_version`）：不印出来模型就只能编。
    let header = format!("{header} · 版本 {}", result.version.shown());
    let room = PREVIEW_BYTES.saturating_sub(header.len() + 1);
    format!("{header}\n{}", clip(&result.text, room))
}

/// 按字符边界截到不超过 `limit` 字节。
fn clip(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut cut = limit;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    &text[..cut]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_support::{context, writer};
    use komo_kernel::types::resource::ResourceMounts;
    use std::path::PathBuf;

    fn read_result(output: &ToolOutput) -> ReadResult {
        serde_json::from_value(output.result.clone()).expect("read 的结果")
    }

    /// 资源那几条共用的现场：一个会话内容目录。
    struct Scene {
        dir: tempfile::TempDir,
        session: PathBuf,
    }

    impl Scene {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let session = dir.path().join("s1");
            std::fs::create_dir_all(session.join("artifacts")).unwrap();
            let review = dir.path().join("skills").join("review");
            std::fs::create_dir_all(&review).unwrap();
            std::fs::write(
                review.join("SKILL.md"),
                "---\nname: review\ndescription: 审代码时用\n---\n\n先看测试。\n",
            )
            .unwrap();
            std::fs::write(review.join("checklist.md"), "1. 有没有测试\n").unwrap();
            Self { dir, session }
        }

        fn mounts(&self) -> ResourceMounts {
            let skills = self.dir.path().join("skills");
            let mut tools = std::collections::BTreeMap::new();
            tools.insert(
                "codemode".to_string(),
                komo_kernel::types::resource::ToolResource {
                    summary: "写一段脚本".into(),
                    doc: "# codemode 参考\n完整说明".into(),
                    schema: serde_json::json!({ "type": "object" }),
                },
            );
            ResourceMounts {
                inherited: Default::default(),
                session_root: Some(std::fs::canonicalize(&self.session).unwrap()),
                skill_dirs: vec![std::fs::canonicalize(&skills).unwrap()],
                skills_off: Default::default(),
                tools: std::sync::Arc::new(tools),
            }
        }

        /// 带这套挂载点的上下文。
        fn ctx(&self) -> ToolContext {
            let mut ctx = context(self.dir.path());
            ctx.mounts = self.mounts();
            ctx
        }
    }

    #[test]
    fn a_block_description_is_listed_as_one_line() {
        let of = |description: &str| {
            skill_summary(&format!(
                "---\nname: x\ndescription: {description}\n---\n正文\n"
            ))
        };
        assert_eq!(of("\"审代码时用\""), "审代码时用");
        assert_eq!(
            of(">\n  查日志、\n  看报警\nplatforms: [linux]"),
            "查日志、 看报警"
        );
        assert_eq!(of("|-\n  写周报: 每周五"), "写周报: 每周五");
    }

    /// 图片不当文本读：整张交给执行器，正文只说它是什么；太大的直接失败并给出办法。
    #[tokio::test]
    async fn inherited_artifact_checks_hash_and_rejects_replaced_links() {
        use komo_kernel::types::digest::ContentHash;
        let scene = Scene::new();
        let mut ctx = scene.ctx();
        let source = scene.dir.path().canonicalize().unwrap().join("original");
        std::fs::write(&source, "parent").unwrap();
        std::sync::Arc::make_mut(&mut ctx.mounts.inherited).insert(
            "artifacts/only".into(),
            (
                source.clone(),
                Some(ContentHash::of_str("parent").to_string()),
            ),
        );
        let tool = ReadTool::new();
        let args = serde_json::json!({"path":"artifact://files/only"});
        let plan = tool.prepare(args.clone(), &ctx).await.unwrap();
        tool.execute(plan.clone(), &ctx, &mut writer(&ctx))
            .await
            .unwrap();
        std::fs::write(&source, "different").unwrap();
        assert!(
            tool.execute(plan.clone(), &ctx, &mut writer(&ctx))
                .await
                .is_err()
        );
        #[cfg(unix)]
        {
            let other = source.with_extension("other");
            std::fs::write(&other, "parent").unwrap();
            std::fs::remove_file(&source).unwrap();
            std::os::unix::fs::symlink(other, &source).unwrap();
            assert!(tool.prepare(args, &ctx).await.is_err());
            assert!(tool.execute(plan, &ctx, &mut writer(&ctx)).await.is_err());
        }
    }

    #[tokio::test]
    async fn an_image_is_attached_whole_and_an_oversized_one_fails() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        std::fs::write(dir.path().join("shot.png"), &png).unwrap();
        let tool = ReadTool::new();
        let plan = tool
            .prepare(serde_json::json!({ "path": "shot.png" }), &ctx)
            .await
            .unwrap();
        let output = tool.execute(plan, &ctx, &mut writer(&ctx)).await.unwrap();
        assert_eq!(
            output.images,
            vec![ToolImage {
                mime: "image/png".into(),
                bytes: png.clone()
            }]
        );
        let preview = output.preview.unwrap();
        assert!(
            preview.starts_with("shot.png 是一张 image/png 图片，16 字节"),
            "{preview}"
        );

        let mut big = png;
        big.resize(IMAGE_LIMIT_BYTES + 1, 0);
        std::fs::write(dir.path().join("big.png"), &big).unwrap();
        let plan = tool
            .prepare(serde_json::json!({ "path": "big.png" }), &ctx)
            .await
            .unwrap();
        let error = tool
            .execute(plan, &ctx, &mut writer(&ctx))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("自动缩小也没成"), "{error}");
    }

    /// 会话产物走的是和本地路径**同一套**读法：计划里逻辑 URI 与真实目标都在，正文的抬头印的是 URI。
    #[tokio::test]
    async fn an_artifact_uri_reads_the_file_under_the_session() {
        let scene = Scene::new();
        std::fs::write(scene.session.join("artifacts/report.md"), "照着做\n").unwrap();
        let ctx = scene.ctx();
        let tool = ReadTool::new();
        let plan = tool
            .prepare(
                serde_json::json!({ "path": "artifact://files/report.md" }),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(plan.operation, Operation::ReadFile);
        assert_eq!(plan.recovery, RecoveryMode::SafeReread);
        assert_eq!(plan.targets.len(), 1);
        assert_eq!(
            plan.targets[0].describe(),
            format!(
                "artifact://files/report.md（{}）",
                std::fs::canonicalize(scene.session.join("artifacts/report.md"))
                    .unwrap()
                    .display()
            ),
            "计划那一行：逻辑入口 + 真实目标"
        );
        assert_eq!(plan.targets[0].access, TargetAccess::Read);

        let result = read_result(&tool.execute(plan, &ctx, &mut writer(&ctx)).await.unwrap());
        assert_eq!(result.path, "artifact://files/report.md", "抬头印逻辑入口");
        assert!(result.text.contains("照着做"), "{}", result.text);
    }

    /// 越权、不认识的 scheme、没有会话目录——**都在 `prepare` 拒绝**，而且说的话要能照着改。
    #[tokio::test]
    async fn a_resource_that_does_not_hold_up_is_refused_before_any_plan() {
        let scene = Scene::new();
        let ctx = scene.ctx();
        let tool = ReadTool::new();
        for (raw, needle) in [
            ("artifact://files/../../etc/passwd", "://"),
            ("skill://ghost", "skill://"),
            ("skill://review/../../s1/artifacts/x", "://"),
            ("tool://ghost/doc", "tool://"),
            ("tool://codemode/manual", "doc 或 schema"),
            ("ftp://host/x", "skill://、tool://、artifact://"),
            ("artifact://files", "://"),
        ] {
            let error = tool
                .prepare(serde_json::json!({ "path": raw }), &ctx)
                .await
                .unwrap_err();
            let ToolError::Failed { message } = &error else {
                panic!("{raw}：{error:?}")
            };
            assert!(message.contains(needle), "{raw}：{message}");
        }

        // 精简装配（没有会话内容目录）：`artifact://` 两条都拒。
        let bare = context(scene.dir.path());
        const RUN: &str = "01a0c495-d37a-7036-83bc-cb9981ba308a";
        const CALL: &str = "01a0c495-d37a-7036-83bc-cb9981ba308b";
        const ATTEMPT: &str = "01a0c495-d37a-7036-83bc-cb9981ba308c";
        let outputs = [
            "artifact://files/report.md".to_string(),
            format!("artifact://{RUN}/{CALL}/{ATTEMPT}/stdout"),
        ];
        for raw in outputs {
            let error = tool
                .prepare(serde_json::json!({ "path": raw }), &bare)
                .await
                .unwrap_err();
            let ToolError::Failed { message } = &error else {
                panic!("{raw}：{error:?}")
            };
            assert!(message.contains("会话"), "{raw}：{message}");
        }
    }

    /// 默认读一个大文件：截断在 `read` 这里按整行发生、说出未读范围，投影原样放行，
    /// 不会再被换成预览——照着引用读回来的模型拿到的是正文，不是又一份预览。
    #[tokio::test]
    async fn a_default_read_of_a_big_file_passes_the_projection_whole() {
        use komo_kernel::projection::{ProjectionContext, ToolResultFacts, project};
        use komo_kernel::types::digest::ContentHash;
        use komo_kernel::types::refs::{ContentRef, OutputRef};

        let scene = Scene::new();
        let ctx = scene.ctx();
        let tool = ReadTool::new();
        // 长行先碰字节上限，短行先碰行数上限：两种都要原样过投影。
        for (name, line) in [("long.txt", "汉".repeat(20)), ("short.txt", String::new())] {
            let body: String = (0..5000)
                .map(|i| format!("line {i:04}: {line}\n"))
                .collect();
            std::fs::write(scene.dir.path().join(name), &body).unwrap();
            let plan = tool
                .prepare(serde_json::json!({ "path": name }), &ctx)
                .await
                .unwrap();
            let output = tool.execute(plan, &ctx, &mut writer(&ctx)).await.unwrap();
            let preview = output.preview.clone().expect("有模型预览");
            assert!(
                preview.lines().next().unwrap().contains("未读"),
                "{preview}"
            );
            assert!(preview.ends_with('\n'), "停在整行上");

            let stored = OutputRef(ContentRef {
                path: "tool-output/1/2/3/output.json".into(),
                size: body.len() as u64,
                hash: ContentHash::of_str(&body),
                pointer: None,
            });
            let printed = project(
                &ToolResultFacts {
                    tool: "read",
                    status: ToolResultStatus::Completed,
                    elapsed_ms: 1,
                    text: Some(&preview),
                    output: &stored,
                    stdout: None,
                    stderr: None,
                    artifacts: &[],
                    images: &[],
                    session_root: None,
                },
                &ProjectionContext {
                    model_result_bytes: DEFAULT_MODEL_RESULT_BYTES,
                    decay: None,
                },
            );
            assert!(printed.contains(&preview), "{name}: {printed}");
            assert!(!printed.contains("超过单条结果上限"), "{name}: {printed}");
        }
    }

    /// 本地路径的行为一个字不变：不是资源就照旧（解析成真实路径，正文抬头还是模型给的那个
    /// 字符串）。
    #[tokio::test]
    async fn a_plain_path_behaves_exactly_as_before() {
        let scene = Scene::new();
        std::fs::write(scene.dir.path().join("a.txt"), "one\ntwo\n").unwrap();
        let ctx = scene.ctx();
        let tool = ReadTool::new();
        let plan = tool
            .prepare(serde_json::json!({ "path": "a.txt" }), &ctx)
            .await
            .unwrap();
        assert!(plan.targets[0].uri().is_none());
        assert_eq!(
            plan.targets[0].path(),
            Some(
                std::fs::canonicalize(scene.dir.path().join("a.txt"))
                    .unwrap()
                    .as_path()
            )
        );
        let result = read_result(&tool.execute(plan, &ctx, &mut writer(&ctx)).await.unwrap());
        assert_eq!(result.path, "a.txt", "本地路径印的还是模型给的那个字符串");
    }

    /// **投影给模型的入口必须真能读回来**（§8.3：超限时给"可读取的完整输出"）。
    ///
    /// 这条把两半接起来：投影那一行里的 URI → 原样交给 `read` → 读到的就是那份落盘的完整
    /// 正文。名字与拼法各改各的就会在这里断掉。
    #[tokio::test]
    async fn the_uri_the_projection_hands_the_model_reads_back_through_read() {
        use komo_kernel::projection::{ProjectionContext, ToolResultFacts, project};
        use komo_kernel::types::digest::ContentHash;
        use komo_kernel::types::refs::{ContentRef, OutputRef, ToolResultStatus};

        let scene = Scene::new();
        let run = "01a0c495-d37a-7036-83bc-cb9981ba308a";
        let call = "01a0c495-d37a-7036-83bc-cb9981ba308b";
        let attempt = "01a0c495-d37a-7036-83bc-cb9981ba308c";
        let relative = format!("tool-output/{run}/{call}/{attempt}/output.json");
        let body = "exit=0\n完整的那一份正文\n";
        let path = scene.session.join(&relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();

        let output = OutputRef(ContentRef {
            path: relative,
            size: body.len() as u64,
            hash: ContentHash::of_str(body),
            pointer: None,
        });
        let facts = ToolResultFacts {
            tool: "bash",
            status: ToolResultStatus::Completed,
            elapsed_ms: 3,
            // 正文没给（超限时就是这样）：只剩引用可给。
            text: None,
            output: &output,
            stdout: None,
            stderr: None,
            artifacts: &[],
            images: &[],
            session_root: None,
        };
        let printed = project(
            &facts,
            &ProjectionContext {
                model_result_bytes: 64,
                decay: None,
            },
        );
        let uri = printed
            .lines()
            .find_map(|line| line.strip_prefix("完整输出："))
            .expect("投影给了引用")
            .split('（')
            .next()
            .expect("引用")
            .to_string();
        assert_eq!(uri, format!("artifact://{run}/{call}/{attempt}/result"));

        let ctx = scene.ctx();
        let tool = ReadTool::new();
        let plan = tool
            .prepare(serde_json::json!({ "path": uri }), &ctx)
            .await
            .unwrap();
        assert_eq!(
            plan.targets[0].describe(),
            // 规划按真实路径判范围：macOS 的临时目录在 `/var` 软链下，真身是 `/private/var`。
            format!(
                "artifact://{run}/{call}/{attempt}/result（{}）",
                path.canonicalize().unwrap().display()
            )
        );
        let result = read_result(&tool.execute(plan, &ctx, &mut writer(&ctx)).await.unwrap());
        assert_eq!(result.text, body, "投影指的那一份就是读到的那一份");
        assert_eq!(result.path, uri);
    }

    #[tokio::test]
    async fn it_returns_the_text_and_the_file_version() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();
        let ctx = context(dir.path());

        let tool = ReadTool::new();
        let plan = tool
            .prepare(serde_json::json!({ "path": "a.txt" }), &ctx)
            .await
            .unwrap();
        assert_eq!(plan.operation, Operation::ReadFile);
        assert_eq!(plan.recovery, RecoveryMode::SafeReread);
        assert_eq!(
            plan.targets[0].path(),
            Some(std::fs::canonicalize(&file).unwrap().as_path())
        );

        let output = tool.execute(plan, &ctx, &mut writer(&ctx)).await.unwrap();
        let result = read_result(&output);
        assert_eq!(result.text, "one\ntwo\n");
        assert_eq!(result.total_lines, 2);
        assert!(!result.truncated);
        assert_eq!(result.version.size, 8);
    }

    #[tokio::test]
    async fn a_truncated_read_says_which_lines_it_did_not_show() {
        let dir = tempfile::tempdir().unwrap();
        let body: String = (1..=10).map(|n| format!("line {n}\n")).collect();
        std::fs::write(dir.path().join("big.txt"), &body).unwrap();
        let ctx = context(dir.path());

        let tool = ReadTool::new();
        let plan = tool
            .prepare(
                serde_json::json!({ "path": "big.txt", "start_line": 3, "line_count": 2 }),
                &ctx,
            )
            .await
            .unwrap();
        let result = read_result(&tool.execute(plan, &ctx, &mut writer(&ctx)).await.unwrap());

        assert_eq!(result.text, "line 3\nline 4\n");
        assert_eq!((result.start_line, result.end_line), (3, 4));
        assert!(result.truncated);
        assert_eq!(
            result
                .unread
                .iter()
                .map(|r| (r.from_line, r.to_line))
                .collect::<Vec<_>>(),
            vec![(1, 2), (5, 10)]
        );
    }

    #[tokio::test]
    async fn pi_offset_and_limit_mean_start_line_and_line_count() {
        let dir = tempfile::tempdir().unwrap();
        let body: String = (1..=10).map(|n| format!("line {n}\n")).collect();
        std::fs::write(dir.path().join("big.txt"), &body).unwrap();
        let ctx = context(dir.path());

        let tool = ReadTool::new();
        let plan = tool
            .prepare(
                serde_json::json!({ "path": "big.txt", "offset": 3, "limit": 2 }),
                &ctx,
            )
            .await
            .unwrap();
        // 计划里存的是规范名：同一次读不因写法不同而换哈希。
        assert_eq!(
            plan.args,
            serde_json::json!({ "path": "big.txt", "start_line": 3, "line_count": 2 })
        );
        let result = read_result(&tool.execute(plan, &ctx, &mut writer(&ctx)).await.unwrap());
        assert_eq!(result.text, "line 3\nline 4\n");
    }

    #[tokio::test]
    async fn an_unknown_argument_is_refused_instead_of_silently_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let error = ReadTool::new()
            .prepare(serde_json::json!({ "path": "a.txt", "from_line": 3 }), &ctx)
            .await
            .unwrap_err();
        let message = error.to_string();
        assert!(
            matches!(error, ToolError::InvalidArguments { .. }) && message.contains("from_line"),
            "{message}"
        );
        assert!(
            message.contains("start_line"),
            "names the right field: {message}"
        );
    }

    #[tokio::test]
    async fn a_byte_budget_also_truncates_and_reports() {
        let dir = tempfile::tempdir().unwrap();
        let body: String = (1..=100).map(|n| format!("line {n}\n")).collect();
        std::fs::write(dir.path().join("big.txt"), &body).unwrap();
        let ctx = context(dir.path());

        let tool = ReadTool::with_byte_limit(20);
        let plan = tool
            .prepare(serde_json::json!({ "path": "big.txt" }), &ctx)
            .await
            .unwrap();
        let result = read_result(&tool.execute(plan, &ctx, &mut writer(&ctx)).await.unwrap());
        assert!(result.truncated);
        assert!(result.text.len() <= 28, "{:?}", result.text);
        assert!(!result.unread.is_empty());
    }

    #[tokio::test]
    async fn a_start_line_past_the_end_reads_nothing_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        let ctx = context(dir.path());
        let tool = ReadTool::new();
        let plan = tool
            .prepare(
                serde_json::json!({ "path": "a.txt", "start_line": 9 }),
                &ctx,
            )
            .await
            .unwrap();
        let result = read_result(&tool.execute(plan, &ctx, &mut writer(&ctx)).await.unwrap());
        assert!(result.text.is_empty());
        assert_eq!(
            result.unread[0],
            UnreadRange {
                from_line: 1,
                to_line: 1,
                reason: "start_line 之前".into()
            }
        );
    }

    /// 宽截图默认缩到 1280 宽交给模型，正文写原尺寸与交出去的尺寸；crop 只交那一块。
    #[tokio::test]
    async fn a_wide_screenshot_is_narrowed_and_a_crop_sends_only_that_region() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let shot = image::RgbImage::from_fn(2880, 1800, |x, y| {
            image::Rgb([(x % 251) as u8, (y % 241) as u8, 7])
        });
        shot.save(dir.path().join("shot.png")).unwrap();
        let tool = ReadTool::new();
        let read = |args: serde_json::Value| {
            let (tool, ctx) = (&tool, &ctx);
            async move {
                let plan = tool.prepare(args, ctx).await.unwrap();
                tool.execute(plan, ctx, &mut writer(ctx)).await.unwrap()
            }
        };
        let output = read(serde_json::json!({ "path": "shot.png" })).await;
        let preview = output.preview.clone().unwrap();
        assert!(preview.contains("2880×1800（缩小，1280×800、"), "{preview}");
        assert_eq!(output.result["sent"]["width"], 1280, "{}", output.result);
        let sent = image::load_from_memory(&output.images[0].bytes).unwrap();
        assert_eq!((sent.width(), sent.height()), (1280, 800));

        let output = read(serde_json::json!({
            "path": "shot.png",
            "crop": { "x": 100, "y": 50, "width": 600, "height": 200 }
        }))
        .await;
        let sent = image::load_from_memory(&output.images[0].bytes).unwrap();
        assert_eq!((sent.width(), sent.height()), (600, 200));
        assert!(
            output
                .preview
                .unwrap()
                .contains("裁出 (100, 50) 起的一块，600×200")
        );

        let output = read(serde_json::json!({ "path": "shot.png", "maxWidth": 0 })).await;
        assert!(output.result.get("sent").is_none(), "{}", output.result);
    }

    #[tokio::test]
    async fn a_missing_file_fails_as_a_result_the_model_can_act_on() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let tool = ReadTool::new();
        let plan = tool
            .prepare(serde_json::json!({ "path": "nope.txt" }), &ctx)
            .await
            .unwrap();
        let error = tool
            .execute(plan, &ctx, &mut writer(&ctx))
            .await
            .unwrap_err();
        assert!(matches!(error, ToolError::Failed { .. }), "{error:?}");
    }

    #[tokio::test]
    async fn a_bad_start_line_is_refused_at_prepare_time() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let error = ReadTool::new()
            .prepare(
                serde_json::json!({ "path": "a.txt", "start_line": 0 }),
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, ToolError::InvalidArguments { .. }),
            "{error:?}"
        );
    }
}

#[cfg(test)]
mod resource_entry_tests {
    use super::*;
    use crate::tools::test_support::{context, writer};
    use komo_kernel::types::resource::{ResourceMounts, ToolResource};

    struct Mounted {
        _dir: tempfile::TempDir,
        ctx: ToolContext,
    }

    /// 两个 skill 根（前面的同名优先）、一个能力面里的工具。
    fn mounted() -> Mounted {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("a");
        let second = dir.path().join("b");
        for (root, name, description) in [
            (&first, "review", "审代码时用"),
            (&second, "review", "被前面的盖住"),
            (&second, "deploy", "\"发版前看\""),
        ] {
            std::fs::create_dir_all(root.join(name)).unwrap();
            std::fs::write(
                root.join(name).join("SKILL.md"),
                format!("---\nname: {name}\ndescription: {description}\n---\n正文 {name}\n"),
            )
            .unwrap();
        }
        std::fs::write(first.join("review").join("checklist.md"), "1. 有没有测试\n").unwrap();
        // 不是 skill（没有 SKILL.md）的目录不列。
        std::fs::create_dir_all(second.join("notes")).unwrap();
        // 指出 skill 目录的链接要拒。
        std::fs::write(dir.path().join("secret.txt"), "别读\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            dir.path().join("secret.txt"),
            first.join("review").join("leak.md"),
        )
        .unwrap();
        let mut tools = std::collections::BTreeMap::new();
        tools.insert(
            "codemode".to_string(),
            ToolResource {
                summary: "你唯一的工具：写一段脚本".into(),
                doc: "# codemode 参考\n入口全表".into(),
                schema: serde_json::json!({ "type": "object", "required": ["code"] }),
            },
        );
        let mut ctx = context(dir.path());
        ctx.mounts = ResourceMounts {
            inherited: Default::default(),
            session_root: None,
            skill_dirs: vec![
                std::fs::canonicalize(&first).unwrap(),
                std::fs::canonicalize(&second).unwrap(),
            ],
            skills_off: Default::default(),
            tools: std::sync::Arc::new(tools),
        };
        Mounted { _dir: dir, ctx }
    }

    /// 错误原文（Debug 会把引号转义）。
    fn message(error: &ToolError) -> String {
        match error {
            ToolError::Failed { message } => message.clone(),
            other => format!("{other:?}"),
        }
    }

    async fn read_text(ctx: &ToolContext, path: &str) -> Result<String, ToolError> {
        let tool = ReadTool::new();
        let plan = tool
            .prepare(serde_json::json!({ "path": path }), ctx)
            .await?;
        let output = tool.execute(plan, ctx, &mut writer(ctx)).await?;
        let result: ReadResult = serde_json::from_value(output.result).unwrap();
        assert_eq!(
            result.path,
            ResourceUri::parse(path).unwrap().to_string(),
            "抬头印逻辑入口"
        );
        Ok(result.text)
    }

    /// skill://：不给路径读 SKILL.md，给了读同目录的文件；同名 skill 前面的根赢；列表带一句简介、去重、不列没有 SKILL.md 的目录。
    #[tokio::test]
    async fn skill_uris_read_skill_files_and_list_the_skills() {
        let m = mounted();
        let text = read_text(&m.ctx, "skill://review").await.unwrap();
        assert!(
            text.contains("正文 review") && text.contains("审代码时用"),
            "{text}"
        );
        let text = read_text(&m.ctx, "skill://review/checklist.md")
            .await
            .unwrap();
        assert!(text.contains("有没有测试"), "{text}");
        let text = read_text(&m.ctx, "skill://deploy/SKILL.md").await.unwrap();
        assert!(text.contains("正文 deploy"), "{text}");

        let list = read_text(&m.ctx, "skill://").await.unwrap();
        assert!(list.contains("skill://review — 审代码时用"), "{list}");
        assert!(list.contains("skill://deploy — 发版前看"), "{list}");
        assert!(
            !list.contains("被前面的盖住") && !list.contains("notes"),
            "{list}"
        );
    }

    /// 关掉的 skill 不列也不读，被它盖住的同名那份也不顶上来。
    #[tokio::test]
    async fn a_skill_switched_off_is_neither_listed_nor_read() {
        let mut m = mounted();
        let review = m.ctx.mounts.skill_dirs[0].join("review");
        m.ctx.mounts.skills_off.insert(review);

        let list = read_text(&m.ctx, "skill://").await.unwrap();
        assert!(!list.contains("skill://review"), "{list}");
        assert!(list.contains("skill://deploy"), "{list}");
        for path in ["skill://review", "skill://review/checklist.md"] {
            let error = read_text(&m.ctx, path).await.expect_err("关掉了");
            assert!(message(&error).contains("关掉了"), "{error:?}");
        }
    }

    /// 指出 skill 目录的链接、不存在的 skill / 文件：都给能照着改的话。
    #[tokio::test]
    async fn skill_uris_refuse_escapes_and_explain_missing_ones() {
        let m = mounted();
        #[cfg(unix)]
        {
            let error = read_text(&m.ctx, "skill://review/leak.md")
                .await
                .unwrap_err();
            assert!(format!("{error:?}").contains("跳出"), "{error:?}");
        }
        let error = read_text(&m.ctx, "skill://ghost").await.unwrap_err();
        assert!(message(&error).contains("read(\"skill://\")"), "{error:?}");
        let error = read_text(&m.ctx, "skill://review/nope.md")
            .await
            .unwrap_err();
        assert!(
            format!("{error:?}").contains("skill://review/nope.md"),
            "{error:?}"
        );
    }

    /// tool://：列这次能调的工具；tool://<工具> 与 /doc 是长说明，/schema 是参数 schema；没有的工具说去哪看。
    #[tokio::test]
    async fn tool_uris_answer_from_the_surface() {
        let m = mounted();
        let list = read_text(&m.ctx, "tool://").await.unwrap();
        assert!(
            list.contains("tool://codemode — 你唯一的工具：写一段脚本"),
            "{list}"
        );
        for uri in ["tool://codemode", "tool://codemode/doc"] {
            let doc = read_text(&m.ctx, uri).await.unwrap();
            assert!(
                doc.contains("# codemode 参考") && doc.contains("入口全表"),
                "{doc}"
            );
        }
        let schema = read_text(&m.ctx, "tool://codemode/schema").await.unwrap();
        assert!(schema.contains("\"required\""), "{schema}");
        let error = read_text(&m.ctx, "tool://bash").await.unwrap_err();
        assert!(message(&error).contains("read(\"tool://\")"), "{error:?}");
    }

    /// 真正的 codemode 工具：tool://codemode/doc 是编进程序的完整参考，比 description 长，且两边对得上。
    #[test]
    fn the_codemode_doc_is_the_full_reference() {
        let tool = crate::tools::codemode::CodemodeTool::new();
        let doc = tool.doc().expect("codemode 有长说明");
        let description = tool.definition().description;
        assert!(
            doc.starts_with("# codemode 参考（tool://codemode/doc）"),
            "{doc}"
        );
        for needle in [
            "api(",
            "256",
            "artifact://",
            "skill://",
            "不会重放",
            "timeout_s",
        ] {
            assert!(doc.contains(needle), "doc 里有 {needle}");
        }
        assert!(doc.chars().count() > 2 * description.chars().count());
        assert!(
            description.contains("read(\"tool://codemode/doc\")"),
            "{description}"
        );
    }
}
