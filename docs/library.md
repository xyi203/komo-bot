# 资料库

> 状态：现行规格（2027-01-01）。实现在 `komo-app/src/library/`、`komo-store/src/repos/library.rs`、
> `komo-gateway/src/http/library.rs`、网页的 `features/bots/panel-library.tsx`。

## 1. 放什么

bot 正式交付给用户的东西：做好的文件、网页链接，和用户说「存起来」的。代码改动、日志、草稿不放，拿不准就不放。
对话里的附件（`inbox/web/`）不会自动进来。

放在本机，不用对象存储。

## 2. 归谁

每个 bot 有自己的资料库。归哪个 bot 由调用的会话决定（`agent_env::resolve`），模型给不了；worker 放的算派它的那个 bot。
重复的定时以建它的 bot 的身份跑（`CronJob.bot`），它交付的也就归那个 bot。

bot 之间能互相查、互相读，只能更新自己的。查的时候自己的排在前面，别的 bot 的写明来自谁。给别人用的 bot
（`memory = private / off`）只查得到自己的，和事项一样；这是工具层面的限制，不是保密：有 shell 的 bot 能读任何文件。

网页上每个 bot 的资料页只列它自己的。bot 改名不影响（记的是 UUID）；bot 删除后资料留着，网页上没有入口，别的 bot 还查得到，
写明来自已删除的 bot。

## 3. 怎么存

- 文件：交付时**复制**一份到 `{data_dir}/library/<bot>/<版本 id>/<文件名>`，原文件之后改了、删了都不影响。不放在
  `bots/<目录名>/` 下面，因为删除 bot 会挪走那个目录。上限 50 MB，一次一个文件，不收目录。
- 记录：`aux.db` 的 `library_items`（一样东西一行）和 `library_versions`（文件的每一版一行，只增不改）。
- 同一个 bot 再放同一个路径或网址，是更新原来那条；换了路径就带上原来的 `id`。内容没变不算新的一版，所以中断后重跑不会多出来。
- 先写文件再写库：中途断电最多留下一份没人指着的文件，不会有记录指着不存在的文件。
- 这个目录在受保护名单里：`edit` 改不了，有 bwrap 时 bash 也写不了。Komo 自己的状态文件（密钥、数据库、别的会话的目录）不收；
  写代码的任务的副本里的文件也不收（`docs/sandbox.md` §3），先取回分支。

## 4. Bot 怎么用

`tools.memory` 的两个动作：

- `deliver { path | url, title?, id? }`：放进去，回条目的编号。
- `library { query?, limit? }`：按标题、文件名、网址、别的 bot 的名字查，给出文件在磁盘上的位置，用 `read` 看。

「主动看看」和沙箱里的写代码任务用不了。

## 5. 网页

资料页（点对话顶上的名字）里一行「资料库」，点进去是全部 / 链接 / 文件，右上角筛选（只看星标）和搜索。按时间分组，
星标的单独一组在最前。点文件是预览，预览里能去来源对话、下载；点链接直接打开。样式见 `DESIGN.md`。

| 接口 | 作用 |
|---|---|
| `GET /v1/library?bot=` | 一个 bot 的，不给是全部 |
| `PUT /v1/library/{id}` | 加或去掉星标 |
| `GET /v1/library/{id}/file[?download=true]` | 最新一版的文件 |

**bot 写的网页要隔离打开。** 它和 Komo 同一个地址，不隔离的话里面的脚本能用用户的登录状态调 `/v1`。除 PDF 外，文件一律带
`Content-Security-Policy: sandbox`（没有 `allow-same-origin`），浏览器把它当成另一个来源；预览的 iframe 也带 `sandbox`。
直接在新标签页打开同样有效。PDF 例外，因为浏览器自带的阅读器在 `sandbox` 里打不开。

## 6. 还没做

看旧版本、删除（打算先进回收站，30 天内能恢复）、按文件正文搜索、依赖多个文件的网页。
