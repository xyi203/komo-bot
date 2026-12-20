//! 每轮的记忆回执（`docs/memory-redesign.md` §7）：取一个会话里存的修订，按 Run 分组，比对这一轮之前与之后，
//! `MEMORY.md` 按行算出加 / 改 / 忘，`SOUL.md` 与主题给前后全文。archive 是换掉、忘掉的副产品，不单列。

use komo_kernel::protocol::http::{
    DocumentChange, MemoryChangesResponse, MemoryLineChange, RunMemoryChanges,
};
use komo_kernel::types::bot_doc::{DocKey, SessionDocRevision};

use crate::app::App;
use crate::app::bot::bot_files::{ARCHIVE, MEMORY, SOUL, is_item};
use crate::service::error::OperationResult;
use crate::service::state::GatewayState;

/// `GET /v1/sessions/{id}/memory-changes`；给了 `runs` 就只回这几轮的（网页首屏只要窗口里的那些轮，一轮结束只要那一轮）。
pub(crate) async fn session_changes(
    state: &GatewayState,
    session: &str,
    runs: Option<&[&str]>,
) -> OperationResult<MemoryChangesResponse> {
    let revisions = state
        .bot_docs
        .repo()
        .session_revisions(session)
        .await
        .map_err(|error| {
            crate::service::error::OperationError::new(
                komo_kernel::protocol::http::ErrorCode::Internal,
                format!("读修订失败：{error}"),
            )
        })?;
    Ok(MemoryChangesResponse {
        runs: only(group(revisions), runs),
    })
}

/// 只留 `runs` 里的那几轮；不给就全留。先按轮分组再挑：一轮的「之前」要看更早的修订。
fn only(mut changes: Vec<RunMemoryChanges>, runs: Option<&[&str]>) -> Vec<RunMemoryChanges> {
    if let Some(runs) = runs {
        changes.retain(|change| runs.contains(&change.run.as_str()));
    }
    changes
}

/// 用户在对话之外改了 `SOUL.md`（网页编辑或终端 `komo soul edit`，不在任何一轮里）：在这个 bot 的主会话里放一行「改了身份说明」回执，
/// 带对比与撤销（`ReplyReceipt::Soul`）。只给人看、不推送；投不进去只记日志。
pub(crate) async fn say_soul_changed(state: &App, bot: &str, via: SoulEditVia, from: u32, to: u32) {
    use komo_kernel::types::reply::{ReceiptDocument, ReplyFrom, ReplyKind, ReplyReceipt};

    use crate::service::durable::chats::say::{Say, SaySource};
    let Ok(core) = state.core() else { return };
    let (main, _) = match core.main_session(bot).await {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!(%error, bot, "找不到主会话，「改了身份说明」的回执没投");
            return;
        }
    };
    let receipt = ReplyReceipt::Soul {
        bot: bot.to_owned(),
        by: "owner".to_owned(),
        documents: vec![ReceiptDocument {
            path: SOUL.to_owned(),
            from_revision: from,
            to_revision: to,
        }],
    };
    let said = core
        .say_in(
            &main.id,
            Say {
                text: format!("用户{}改了身份说明（SOUL.md 第 {to} 版）", via.place()),
                model_note: Some("（新的 SOUL.md 下一轮开头会带上；照新的做。）".to_owned()),
                source: SaySource::Quiet,
                key: format!("soul-edit:{bot}:{to}"),
                data: serde_json::json!({
                    "kind": ReplyKind::Receipt,
                    "from": ReplyFrom {
                        builtin: Some("owner_edit".to_owned()),
                        name: format!("你{}改的", via.place()),
                        at: Some(state.clock.now()),
                        ..ReplyFrom::default()
                    },
                    "receipt": receipt,
                }),
            },
        )
        .await;
    if let Err(error) = said {
        tracing::warn!(%error, bot, "「改了身份说明」的回执没投进主会话");
    }
}

/// 对话之外改 `SOUL.md` 的地方。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SoulEditVia {
    Web,
    Terminal,
}

impl SoulEditVia {
    fn place(self) -> &'static str {
        match self {
            SoulEditVia::Web => "在网页上",
            SoulEditVia::Terminal => "在终端里",
        }
    }
}

/// 按 Run（先出现的在前）、再按文档分组，算出每份文档这一轮的改动。
fn group(revisions: Vec<SessionDocRevision>) -> Vec<RunMemoryChanges> {
    // (run, [(key, 第一版之前的正文, 第一版号, 最后一版正文, 最后一版号)])
    type Span = (DocKey, String, u32, String, u32);
    let mut runs: Vec<(String, Vec<Span>)> = Vec::new();
    for entry in revisions {
        let Some(run) = entry.revision.change.run.clone() else {
            continue;
        };
        if entry.key.path == ARCHIVE {
            continue;
        }
        let at = match runs.iter().position(|(id, _)| *id == run) {
            Some(at) => at,
            None => {
                runs.push((run, Vec::new()));
                runs.len() - 1
            }
        };
        let spans = &mut runs[at].1;
        match spans.iter_mut().find(|span| span.0 == entry.key) {
            Some(span) => {
                span.3 = entry.revision.content;
                span.4 = entry.revision.revision;
            }
            None => spans.push((
                entry.key,
                entry.before,
                entry.revision.revision,
                entry.revision.content,
                entry.revision.revision,
            )),
        }
    }
    runs.into_iter()
        .filter_map(|(run, spans)| {
            let documents: Vec<DocumentChange> = spans
                .into_iter()
                .filter_map(|(key, before, first, after, last)| {
                    let mut change = DocumentChange {
                        scope: key.scope.as_str().to_owned(),
                        bot: key.bot.clone(),
                        path: key.path.clone(),
                        from_revision: first.saturating_sub(1),
                        revision: last,
                        lines: Vec::new(),
                        before: None,
                        after: None,
                    };
                    if key.path == MEMORY {
                        change.lines = line_changes(&before, &after);
                        if change.lines.is_empty() {
                            return None;
                        }
                    } else {
                        if before == after {
                            return None;
                        }
                        change.before = Some(before);
                        change.after = Some(after);
                    }
                    Some(change)
                })
                .collect();
            (!documents.is_empty()).then_some(RunMemoryChanges { run, documents })
        })
        .collect()
}

/// 两行事实正文（去掉列表符号与日期）有多像：相邻字对的 Dice 系数，0 到 1。
fn similarity(a: &str, b: &str) -> f64 {
    fn pairs(text: &str) -> std::collections::BTreeSet<(char, char)> {
        let chars: Vec<char> = crate::app::bot::bot_files::fact_body(text)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        chars.windows(2).map(|w| (w[0], w[1])).collect()
    }
    let (a, b) = (pairs(a), pairs(b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    2.0 * a.intersection(&b).count() as f64 / (a.len() + b.len()) as f64
}

/// 两版 `MEMORY.md` 之间按行的改动（只看事实行，标题与空行不算）：最长公共子序列之外的行，
/// 同一处的删与加配成「改」，多出来的是单独的忘或加。
pub(crate) fn line_changes(before: &str, after: &str) -> Vec<MemoryLineChange> {
    let a: Vec<&str> = before
        .lines()
        .map(str::trim)
        .filter(|l| is_item(l))
        .collect();
    let b: Vec<&str> = after
        .lines()
        .map(str::trim)
        .filter(|l| is_item(l))
        .collect();
    let (n, m) = (a.len(), b.len());
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let mut removed: Vec<&str> = Vec::new();
    let mut added: Vec<&str> = Vec::new();
    // 同一段里删掉的与加上的按像不像配成「改」，不按位置：新行插在标题后面，位置配会把新加的一句配给被换的那句
    let flush =
        |removed: &mut Vec<&str>, added: &mut Vec<&str>, out: &mut Vec<MemoryLineChange>| {
            let mut taken = vec![false; added.len()];
            let mut pair: Vec<Option<usize>> = removed
                .iter()
                .map(|old| {
                    let best = added
                        .iter()
                        .enumerate()
                        .filter(|(k, _)| !taken[*k])
                        .map(|(k, new)| (similarity(old, new), k))
                        .filter(|(score, _)| *score * 3.0 >= 1.0)
                        .max_by(|x, y| x.0.total_cmp(&y.0))
                        .map(|(_, k)| k);
                    if let Some(k) = best {
                        taken[k] = true;
                    }
                    best
                })
                .collect();
            // 配完正好剩一删一加（整句换掉、字面不像，如「用 pnpm」→「用 bun」）：没有歧义，也算「改」
            let left_old: Vec<usize> = (0..removed.len()).filter(|&i| pair[i].is_none()).collect();
            let left_new: Vec<usize> = (0..added.len()).filter(|&k| !taken[k]).collect();
            if let ([i], [k]) = (left_old.as_slice(), left_new.as_slice()) {
                pair[*i] = Some(*k);
                taken[*k] = true;
            }
            for (old, k) in removed.iter().zip(pair) {
                out.push(MemoryLineChange {
                    old: Some((*old).to_owned()),
                    new: k.map(|k| added[k].to_owned()),
                });
            }
            for (k, line) in added.iter().enumerate() {
                if !taken[k] {
                    out.push(MemoryLineChange {
                        old: None,
                        new: Some((*line).to_owned()),
                    });
                }
            }
            removed.clear();
            added.clear();
        };
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            flush(&mut removed, &mut added, &mut out);
            i += 1;
            j += 1;
        } else if lcs[i + 1][j] >= lcs[i][j + 1] {
            removed.push(a[i]);
            i += 1;
        } else {
            added.push(b[j]);
            j += 1;
        }
    }
    removed.extend(&a[i..]);
    added.extend(&b[j..]);
    flush(&mut removed, &mut added, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;
    use komo_kernel::types::bot_doc::{DocAuthor, DocChange, DocRevision};

    fn change(old: Option<&str>, new: Option<&str>) -> MemoryLineChange {
        MemoryLineChange {
            old: old.map(str::to_owned),
            new: new.map(str::to_owned),
        }
    }

    #[test]
    fn only_keeps_the_asked_runs_and_everything_without_a_filter() {
        let runs = |names: &[&str]| -> Vec<RunMemoryChanges> {
            names
                .iter()
                .map(|run| RunMemoryChanges {
                    run: (*run).to_owned(),
                    documents: Vec::new(),
                })
                .collect()
        };
        let names = |changes: Vec<RunMemoryChanges>| -> Vec<String> {
            changes.into_iter().map(|change| change.run).collect()
        };
        assert_eq!(names(only(runs(&["a", "b", "c"]), None)), ["a", "b", "c"]);
        assert_eq!(
            names(only(runs(&["a", "b", "c"]), Some(&["c", "a", "x"]))),
            ["a", "c"]
        );
        assert!(only(runs(&["a"]), Some(&[])).is_empty());
    }

    #[test]
    fn lines_are_added_replaced_and_forgotten() {
        let before =
            "# 记忆\n- 2026-12-01 喜欢简短的回复\n- 2026-12-01 周报用中文\n- 2026-12-01 住在杭州\n";
        let after = "# 记忆\n- 2026-12-09 周三晚上打羽毛球\n- 2026-12-01 喜欢简短的回复\n- 2026-12-09 周报用中文，三段以内\n";
        assert_eq!(
            line_changes(before, after),
            [
                change(None, Some("- 2026-12-09 周三晚上打羽毛球")),
                change(
                    Some("- 2026-12-01 周报用中文"),
                    Some("- 2026-12-09 周报用中文，三段以内")
                ),
                change(Some("- 2026-12-01 住在杭州"), None),
            ]
        );
        assert!(line_changes(before, before).is_empty());
    }

    /// 新行插在最上面、被换的那句在下面：按像不像配，不按位置把新加的一句配给被换的那句。
    #[test]
    fn a_new_line_above_a_replaced_one_is_not_taken_for_the_replacement() {
        let before = "- 2026-12-09 周报用中文\n- 2026-12-09 喜欢简短的回复\n";
        let after = "- 2026-12-09 周三晚上打羽毛球\n- 2026-12-09 周报用中文，三段以内\n- 2026-12-09 喜欢简短的回复\n";
        assert_eq!(
            line_changes(before, after),
            [
                change(
                    Some("- 2026-12-09 周报用中文"),
                    Some("- 2026-12-09 周报用中文，三段以内")
                ),
                change(None, Some("- 2026-12-09 周三晚上打羽毛球")),
            ]
        );
    }

    fn revision(key: DocKey, run: &str, n: u32, before: &str, content: &str) -> SessionDocRevision {
        let mut change = DocChange::new(DocAuthor::Model, "记一行");
        change.session = Some("s".into());
        change.run = Some(run.into());
        SessionDocRevision {
            key,
            revision: DocRevision {
                revision: n,
                content: content.into(),
                change,
                created_at: Timestamp::now(),
            },
            before: before.into(),
        }
    }

    #[test]
    fn a_run_spans_from_its_first_save_to_its_last_and_skips_the_archive() {
        let memory = DocKey::bot("b", MEMORY);
        let found = group(vec![
            revision(memory.clone(), "r1", 3, "- a\n", "- x\n- a\n"),
            revision(DocKey::bot("b", ARCHIVE), "r1", 1, "", "[..] a\n"),
            revision(memory.clone(), "r1", 4, "- x\n- a\n", "- x\n"),
            revision(DocKey::shared(MEMORY), "r2", 1, "", "- 叫我 Yi\n"),
        ]);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].run, "r1");
        let doc = &found[0].documents[0];
        assert_eq!((doc.from_revision, doc.revision), (2, 4));
        assert_eq!(doc.lines, [change(Some("- a"), Some("- x"))]);
        assert_eq!(found[1].documents[0].scope, "shared");
    }
}
