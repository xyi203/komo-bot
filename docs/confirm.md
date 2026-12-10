# 对外动作：无人值守时先问用户

> 状态：现行规格（lean 阶段 6，2026-12）。原来的确认卡（`Checkpoint::Confirm`、`komo.confirm`、
> `confirm_timeout_mins`、`/approve` `/reject`）整体删除，做法按 `docs/lean.md` 第二次修订 §2 改成"拒绝，先问"。
> 不带文件名的章节号指 [`komo_bot.md`](komo_bot.md)。

## 1. 规则

- 清单默认是空的：内置工具都不算"对外"；只有用户在 MCP 服务器配置里写了 `outward = ["工具名或模式"]`
  的工具才算（`Tool::outward()`，同 `read_only` / `tool_exposure`，不信服务器自报的 hint）。
- **有人值守的 Run 照常执行**。
- **无人值守的 Run**（唤醒、Cron、worker、监听事件、任务交回起的）调这样的工具：不执行、不挂起、不等批准，
  结果是一条报错，告诉模型下一步：

      <工具> 需要用户同意。先 komo item ask <item> --question "…" --option 同意 --option 不同意；
      答复会唤醒你，那一轮可以直接调用。

- **用户答复（`item.answer`）唤醒的那一轮按有人值守处理**，可以直接调用。Gateway 不用记住"批准了哪份计划"，
  重启也不会丢审批。
- 没有"总是允许"，也没有确认卡与超时配置；想少被拒，就把工具从对外清单里拿掉。
- codemode 脚本里的嵌套调用同样受这条规则管：无人值守时被拒，报错文字相同。

## 2. 无人值守怎么判

`komo-runtime/src/durable/harness/confirm.rs` 的 `attended`：看 Run 的**第一条输入**（`komo.live.run.inputs[0]`
对应的 entry），出身不会因为后来的插话改变；只读已提交的事实，重启后算出来一样。

| 第一条输入 | 有人值守 |
|---|---|
| 对话会话里人打的字 | 是 |
| `item.answer`（用户答复） | 是（任务会话里被答复唤醒的那一轮也算） |
| `cron.input`、`wake.fire`、`monitor.event`、`monitor.end`、`task.result` | 否 |
| 任何输入，会话不是对话会话（任务、Cron） | 否 |

`is_trigger_input` 用同一张表（对话列表不把触发器起的 Run 当成人说的话）。

## 3. 边界

bash 不在内：脚本里的 shell 里的 `curl`、`lark-cli` 照样能对外，这条规则挡不住，不装作挡得住。真正的边界来自
执行环境（沙箱档位，`docs/lean.md` §2.3）。

## 4. 与旧文档的差别

删掉的东西：确认卡与 `komo.confirm` document、`confirm` checkpoint 阶段、`intervention` 的 `confirm` 种类与
`approve` / `reject` 答复、Telegram 的 `/approve` `/reject`、`[execution] confirm_timeout_mins`、网页的确认卡按钮。
`intervention` 只剩 `verify`（结果不明）与 `blocked`（停住）两类。
