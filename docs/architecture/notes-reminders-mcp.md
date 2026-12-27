# 笔记、日程提醒与 MCP

路径相对 `desktop/`，`core/` = `rust-core/src/`。

## 笔记

`core/notes` 是本地优先的 Markdown 库（独立 `notes.db`，`synchronous=FULL`），远端是个人账号 FileNode 的 `Notes` 目录，带 ifInState 条件写；冲突不覆盖，界面并排对比。设计与限制见 `docs/notes-v1-requirements-and-design.md`。

- 同步（`core/notes/sync.rs`，调度在 `core/app/notes_api.rs` 的 `run_notes`，FileNode 读写由 `core/syncer/notes.rs` 实现 `Remote` / `Changer`）：先拉后推，推送顺序是 目录 → 附件 → 笔记，每轮最多 12 条。**单条失败记在那一条上**（`Entry.sync_error` 等，分类与退避在 `core/notes/failure.rs`），不终止整轮；只有整个账号的问题（离线、未登录、Notes 根目录不见）才终止并写进 `Vault.error`。暂时性失败按条退避 5 秒 / 30 秒 / 2 分钟 / 10 分钟，连续 3 次才显示；服务器明确拒绝的（2207 无权限 / 2209 不接受 / 2210 配额 / 2211 过大）停止自动重试，修改内容、点重试、「立即同步」或程序升级后首次启动（`Service::reset_failures_once`）才再试。
- `ifInState` 是**整个网盘**的版本号，别的文件变了也会 stateMismatch：这是 `NoteError::StateChanged`，在 `push` 里刷新视图后重试，不是笔记冲突（2202 只表示这一条的远端内容变了）。
- 写请求没收到响应时不比 blobId（Stalwart 落库后会换）：发送前把 `Entry.intent` 与正文摘要 `intent_hash` 落库，下一轮拉取按 名称 + 位置 + 正文 认领（`own_write`、新建的 lost 分支）；拉取没见到同名文件才重新创建。新建前若视图里已有同名远端文件一律不创建，等拉取配对。
- 远端视图 `RemoteView` 在轮与轮之间保留，用 `FileNode/changes` 推进（`Changer`，失败退回全量快照）；视图没变且上一遍拉取全部完成（`settled`）时跳过拉取阶段。
- 笔记只等还在正常排队的附件（`advancing`）；失败、冲突、远端已删的附件不挡笔记。只改名 / 移动 / 进回收站不重传正文（更新时不带 `blobId`）。
- 新建后没上传过就进回收站的记录只留本机回收站（`local_only_trash`），恢复后才上传。
- 保存到本机是 0.5 秒防抖；编辑触发的上传等输入停 3 秒（最长 15 秒），切换笔记 / 离开模块 / 窗口回到前台走 `NudgeNotes` 立即触发（750ms 合并一阵通知）。一轮没有任何进展时不立刻续跑；另有每 60 秒的定时核对。
- 输入时后台拉到新版（保存报 2201）：`StashNote` 把这篇转成冲突，本机 = 输入、远端 = 新版；做不到（本机另有未上传改动）才显示「另存为恢复笔记」。
- 界面：库级错误只在侧栏底部一句灰字；单条问题在标题栏状态（点开看原因、重试、技术详情）、目录树圆点与侧栏底部「N 项未同步」清单（`note-problems.tsx`）。
- 实时预览每个文档版本只解析一次（`lib/notes/parse-note.ts`），区块按自身源码复用；**不要**在区块组件里再整篇解析，否则输入时间随区块数平方增长。渲染元素带 `data-note-from/to` 源码偏移，供点击定位光标与勾选任务；复用的区块偏移会过期，用 `posAtDOM` 现算。
- 时间：`Entry.created` 是本地/服务端 FileNode 创建时间，front matter 的 `created`/`date` 优先显示；时间只显示不参与同步。
- 日记：`OpenJournal`（`core/app/notes_journal.rs`）展开 Obsidian 日期写法与模板并建目录，已存在的不覆盖（改模板只影响之后新建的日记）；设置键 `notesJournal*` 随 `ai-settings.json` 同步。
- 日历月/周/日视图的日期旁显示当天日记与当天新建或修改的笔记（`ListNotesByDay`）；跨模块打开笔记用 `requestOpenNote`：笔记模块还没挂载时先记下，挂载后接手。
- 回归：`pnpm test:notes`、`pnpm test:notes-browser`（需先 `pnpm build`，用系统 Chrome/Edge）、`cargo test -p czlmail-core notes`。

## 日程提醒

- `core/app/reminder_loop.rs` 每 30 秒展开前后 8 天的事件，按 `alerts` 的 OffsetTrigger 在到点时弹系统通知；循环在启动时拉起（`start_reminder_loop`），跟随应用而不是某个会话，覆盖所有登录的日历（`reminder_accounts`：已配置、没退出、没移除的登录，离线的按缓存照样提醒）。
- 不持久化已提醒记录（只存内存），错过超过 10 分钟的不补发（睡眠唤醒、刚启动时不会一口气弹出一堆旧提醒）。通知 ActionID 以 `event:` 开头时跳到日历。
- 移动端另把未来 30 天内最近的 60 条提醒整表登记成系统定时通知（宿主请求 `scheduleReminders`，受 iOS 64 条上限约束），时机是会话连上、日历同步落库、保存设置、退出登录、回到前台与每小时滚动；登记成功后轮询不再弹通知，失败时轮询照常；桌面端不登记。
- 任务到期提醒（`core/app/reminders.rs`，设置 `notifyTasks` 默认开）共用这套轮询与登记：未完成（已取消同完成）、有截止时间的任务，带 alerts 定义时按截止时间算（相对开始与结束都按截止；全部已确认就不提醒，不退回默认），没有定义时在截止时刻、全天任务当天 9:00。重复的任务按截止时间展开（`Event::due_times`），每次各提醒，`ListTasks` 显示今天起的下一次截止（完成仍是整个系列）；只解析原文带 `"due"` 的对象（每 30 秒一次不能全量解析日程）。
- ActionID `task:<账号>/<id>` 与邮件通知一样进打开请求队列（kind `task`，冷启动不丢），`integration.tsx` 经 `requestOpenTask` 交给待办模块。

## MCP（AI 助手）

- 默认关闭，在「AI 助手」页开启。桌面端在 `127.0.0.1:47830/mcp`（被占用时随机端口，`core/app/ai_mcp.rs`）提供 Streamable HTTP（rmcp + axum，`core/app/ai_mcp_server.rs`），Bearer 令牌鉴权（常量时间比较），**带 Origin 头的请求一律拒绝**（防浏览器页面打本地端口）。
- 端点、工具与 stdio 桥只编进桌面端（rmcp / axum 在 `rust-core/Cargo.toml` 里按目标排除）：手机上没有本机 AI 客户端可连，移动端照常读写开关（随 `ai-settings.json` 同步），`start_mcp` 什么也不做。
- `czlmail.exe mcp` 是 stdio 桥（`core/mcpbridge`，由壳 `src-tauri/src/lib.rs` 的 `run` 分流，不建窗口、不占单实例锁）：读 mcp.json 连到正在运行的桌面端，把远端工具原样转发；桌面端没运行或 MCP 没开时直接报错（2141），不拉起桌面程序。数据只有桌面端一个读写方，不会出现两个进程同时同步。
- 工具按功能分在 `core/app/mcp_tools_{mail,organize,compose,calendar,contacts,smart,notes}.rs`，公共部分（注解、开关、账号解析）在 `mcp_tools.rs`，参数 schema 在 `mcp_tools_schema.rs`。工具名称、说明、参数 schema 与输出 JSON 是用户 AI 客户端在用的契约，`core/app/testdata/mcp_tools_go.json` 是冻结清单，`mcp_tools_tests.rs` 逐项比对。新增工具同步更新该测试与 AI 助手页（`components/assistant/assistant-shell.tsx`）。
- 权限分四级，防止邮件正文里的提示注入诱导 AI 往外发信或批量删信（开关在执行时读设置）：
  - 直接可用：全部只读工具，以及只增不删的写入——存草稿、新建日程/任务、勾选完成、已读/星标/标签；筛选文件夹的增改删（只动定义不动邮件）
  - 「允许 AI 整理邮件与日程」（`mcpAllowModify`，默认关）：移动邮件（含归档/回收站/垃圾邮件）、改删日程与任务、回复邀请
  - 「允许 AI 发送邮件」（`mcpAllowSend`，默认关）：`send_email`
  - 「允许 AI 附上本机文件」（`mcpAllowLocalFiles`，默认关，只存本机不同步）：草稿附件用本机路径。附进草稿的文件能用 `read_attachment` 读出来，等于让 AI 读本机文件，所以单独一个开关；base64 附件不受它限制
- 附件：`read_attachment` 文本类返回文本、png/jpeg/gif/webp（5MB 内，按内容嗅探）返回 ImageContent；其它类型与整理附件用 `save_attachment`：先落到界面打开附件的同一目录（`attachment_plan` + `ensure_downloaded`，带 Zone.Identifier），可选 `directory`（绝对路径，否则 2083）再复制过去（`copy_no_overwrite`，重名加序号、从不覆盖）；可执行类扩展名（`dangerous_ext`）不复制到自定义目录——否则提示注入能让 AI 把脚本写进启动目录。
- 不提供彻底删除与清空文件夹（回收站可找回是最后一道保险），也不提供给日程加参加者（服务器会发邀请，等于发信）。每个工具都带 ToolAnnotations（readOnly/destructive/openWorld），客户端据此决定是否先问用户。
- 多登录：工具一律按本机账号 id 走 `route`；省略 `accountId` 时默认主登录的个人账号，`list_emails` / `list_identities` 省略时覆盖每个登录的个人账号，`search_emails` 省略时搜所有登录的全部账号（某个账号失败记进 `skipped`）；`list_accounts` 带 `signIns` 与 `defaultAccountId`。
- 写信（`create_draft` / `send_email`，`mcp_tools_compose.rs`）必须带发件身份，按 指定 > 设置默认 > 登录地址 > 首个 选，与写信面板一致；身份可以是别的账号的（按地址取第一个，身份 id 只在唯一时认），邮件就在那个账号里创建，转发的附件随之搬过去。正文 + `div.signature` + `div.czl-quote` 的结构与面板相同；回复填 In-Reply-To/References，转发引用原附件 blob；引用原文用纯文本转成的 HTML（内核没有 DOMPurify，不直接嵌原 HTML）。
- 草稿附件：`create_draft` 的 `attachments` 与 `add_draft_attachments` 收本机绝对路径（不收 `\\server\share` 等网络路径，Windows 访问时会交出登录凭据的哈希）或 base64 内容（带文件名）。给已有草稿加附件与写信面板一样重存整封草稿（收件人、正文、In-Reply-To/References、原有附件与内嵌图片；正文超过 1MB 被截短过的拒绝，免得丢内容），再删旧稿，返回新草稿 id。`send_email` 不收附件参数，也不能转发草稿，免得邮件里的提示注入让 AI 不经用户检查就把草稿里的本机文件发出去。
- `search_emails` 走服务端 `Email/query`（`Syncer::query_server`，条件见 `core/syncer/search.rs` 的 `EmailFilter`），失败时退回本地 FTS 再套条件。
