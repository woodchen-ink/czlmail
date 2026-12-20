# 同步

路径相对 `desktop/`，`core/` = `rust-core/src/`。

## 请求限额

API 请求经 `core/jmap/limit.rs`（`Client` 内部）：同时在途的不超过会话的 `maxConcurrentRequests`（没公布按 4），多的排队；服务器回 `limit: maxConcurrentRequests`（400，名额按服务器上的用户计，同一个人的其它设备也占着）时退避重试 3 次。推送、上传下载不占名额。

## 邮件增量

单条 EventSource 驱动全部增量，不轮询（`core/syncer/push.rs` 的 `sync_loop`）。硬约束：

1. state token 与数据同事务提交（`store::set_state` 只接受 `&Transaction`）
2. 每次重连后强制全账号同步（EventSource 不补发断线期间的 StateChange）
3. 元数据同步不碰正文列与附件清单（`core/store/email.rs`）
4. 每轮落库后调 `SyncEvents::changed` 通知界面——不能只靠 `new_mail`，否则首次引导后界面收不到刷新
5. 回调在锁外执行

- 连上/重连后的那一轮全账号同步个人账号排最前（`ordered_accounts`），每个账号邮件一落库就发 `mail:changed`，不等它的日历/通讯录/网盘（`sync_account_then`）。
- 进度（`syncer::RoundStatus`，按账号计）经 `mail:sync-status` / `GetMailSyncStatus` 给界面（`core/app/sync_events.rs`），另带 `pending`（本机还没有邮件 state 的账号）：空列表属于 pending 账号时显示「正在同步邮件」与进度（`mail-sync-state.tsx`），侧栏显示骨架；那一轮失败则显示原因与重试，不显示「没有邮件」。网关账号的上游邮箱暂时不可用（要重新授权、首次导入中、已暂停）是账号状态，不算这一轮失败，也不计入 pending。
- 首次只引导整个账号最近 500 封（`BOOTSTRAP_WINDOW`）；state 覆盖整个账号。窗口之外的邮件两条路径进缓存，两者都不写 state、不拿同步锁：
  - 翻页 `ListEmails`：邮箱本地数 < 服务端 totalEmails（`store::mailbox_coverage`）时，先 `Email/query` 取该页 id，只 get 本地缺的（`Syncer::fill_mailbox_page`）。不能只在本地页不满时补——移进归档的新邮件会让本地看似满页而中间缺一段。离线或超时 10s 回落本地（`FILL_PAGE_TIMEOUT`）。
  - 文件夹右键「从服务器拉取全部邮件」`PullMailbox`（`Syncer::pull_mailbox`）：后台按 500 一批拉元数据（不拉正文），以服务端返回空页终止，进度走 `mail:pull-progress`。

## 写操作与乐观更新

- 写操作一律走服务端 `Email/set`，不在本地先改；`not_updated` / `not_destroyed` 必须显式检查（`core/syncer/actions.rs` 的 `first_set_error`）。写成功后只同步邮箱与邮件（`sync_mail`），不跑 `sync_account`——后者带 PIM 同步，会让每次删除多等几个来回。
- 界面乐观更新（`mail-shell.tsx` 的 `mutate`）：删除/移动/归档/垃圾邮件/已读/星标/固定立即改列表、跳下一封、调侧栏未读数，请求后台执行；完成前任何重新加载都套 `overlay`（隐藏 id + 字段补丁，按操作序号撤销），失败时提示并重载恢复。阅读栏自动标记已读也走这里，不阻塞正文显示。
- 只列未读的视图（「未读」、带未读条件的筛选文件夹，`isUnreadOnlyView`）里手动标为已读是 `leave`：邮件像删除一样离开列表、选中跳到下一封，撤销按 patch 改回；自动标记（打开、回复）不走 `leave`，否则会一路标下去。自动标为已读的那封留到选中移走：重新加载的结果里没有它时 `keepOpen` 把它补回原位（只补本机已标为已读的），选中换走后重读一次它才离开；触底加载的起点只数未读的，否则下一页漏一封。
- `reload` 经 ref 调最新的 `refreshLoaded`：操作完成时用户可能已切到别的文件夹，用发起时的闭包会把旧文件夹加载回来盖掉新列表。
- 同步推送与操作完成后的重载是静默刷新已加载的整段（`refreshLoaded` → `loadPrefix`，按 200 分批），不能只重载第一页、不显示骨架，否则翻过几页后列表缩回、滚动条跳动。
- 触底加载的 IntersectionObserver 以列表滚动容器为 root，距底部约 1200px 预加载下一页（以窗口为 root 时 rootMargin 被容器裁剪）。

## 从别处打开邮件

点系统通知与 `czlmail://` 链接一样进打开请求队列（`TakeOpenRequests`，`core/app/open_requests.rs`；冷启动时界面还没加载，直接发事件会丢），界面经 `requestOpenEmail` 交给邮件模块（订阅前发出的请求先存着，挂载后 `takePendingOpenEmail` 取走）。

`openEmailIn` 先问后端 `LocateEmail`（`core/store/locate.rs`）：邮件在哪个文件夹（优先当前打开的，其次收件箱，垃圾邮件与回收站最后）、在列表顺序里排第几，据此切文件夹并用 `loadPrefix` 一次加载到那一页（最多 2000 封，`minDepth` 是之后每次重新加载的深度下限，否则同一轮里的重载会把列表缩回第一页）；行渲染出来后 `email-list.tsx` 按 `data-email-key` 把它 `scrollIntoView({block:"nearest"})`。只设置选中 id 会出现「打开了但列表停在原处」。滚过的 id 记在 ref 里，列表刷新不把用户滚回去；选中的是会话里较早一封时滚到代表该会话的行。

## 账号增减

会话里的账号会在运行中增减（别人共享、撤销共享、改名）：`core/syncer/session_refresh.rs` 重读会话资源，时机是推送里出现会话没有的账号、每次断线重连、「立即同步」、兜底每 10 分钟；API 响应里的 sessionState 与当前会话不同时也请求重读（`note_session_state`，同一个值只请求一次）。

- 用 `Client::fetch_session` 只取回不换上，校验通过才 `set_session`——在用的会话不能被超时后迟到的结果直接改写。没有个人账号的结果视为服务端异常不换上。
- 缓存里有、会话里没有的账号（含程序关着时被撤销的，连上时 `prune_accounts` 记一次）连续两次缺失才持同步锁 `Store::remove_account` 删缓存：信任名单、译文只存本机，一次瞬时异常不能删掉它们。
- 有变化时回调 `SyncEvents::accounts_changed`（更新账号表、发 `session:accounts-changed`），再引导新账号；首次引导不弹新邮件通知。

## 日历 / 通讯录 / 网盘

- `core/syncer/pim.rs`：跟在邮件同步之后，首次全量（先空 ids 的 /get 取 state，再 /query 分页），之后 /changes。Calendar/AddressBook 容器每次整表替换。写操作 `set_pim`（`core/syncer/pim_write.rs`）成功后立即增量同步该类型并发 `pim:changed`（与 `mail:changed` 分开，日历变化不重载邮件列表）。
- 重复事件不落库展开，`list_events`（`core/app/calendar.rs`）查区间候选后用 `pim::Event::expand`（`core/pim/expand.rs`、`recurrence.rs`）展开；`start_at/end_at` 列只作范围索引，无限重复的 `end_at` 为 NULL。农历等非公历 rscale 不展开。
- 界面与 API 之间一律用本机时间（LocalDateTime），后端写回时换算到事件自己的时区。
- 网盘里的同步文件（模板、AI 设置、账户设置、标签、筛选文件夹、签名、附加登录，`core/app/drive_sync*.rs`）一律条件写：`Syncer::catch_up_files` 让网盘缓存追上服务器并取版本号，读缓存合并后经 `Syncer::set_files_if_in_state` 带 `ifInState` 写回（新建文件夹与文件也带）。别的设备在这之间写过网盘时服务器拒绝（2176 `SyncError::FilesChanged`，`alreadyExists` 同样处理），`retry_drive_sync` 整轮重读重合并，最多 3 次。`ifInState` 是整个网盘的版本号，笔记等别的文件变了也会撞上，重试即可。
- `catch_up_files` 只在缓存真的变了时发 `pim:changed`（网盘变化会触发各同步文件合并，无条件通知会来回触发）。探测确定服务器忽略 `ifInState` 时（`supports_if_in_state`，按账号记住）才退回直接写，探测时断网不写。模板的过期墓碑每轮都清，否则每轮都判成要上传。

## 同步到系统日历 / 通讯录（Android）

- 单向、只读：服务器 → 系统日历 / 系统通讯录，系统应用里看得到、别的应用用得上，不能在那边改。只有 Android 做（应用能在系统里登记自己的账号，数据与用户别的账号分开）；iOS / macOS 没有应用自己的账号，写进去会混进用户的本地或 iCloud 容器，不做。
- 日历、通讯录各一个开关（`app_settings` 的 `systemSyncCalendars` / `systemSyncContacts`，本机设置、默认关，在设置 → 日历 / 通讯录里），打开时才向用户要对应的系统权限（`SetSystemSync`，没给报 2274 / 2276、开关不动）。
- 整表对账（`core/app/system_sync.rs`）：内核把应当出现在系统里的全部行交给原生壳（宿主请求 `syncSystemCalendars` / `syncSystemContacts`），原生壳按每行的哈希与系统里已有的比对，只增删改有变化的。内核不记上一次交了什么：退出登录、移除账号、服务器端删除都只是「这次的表里没有它」。只算所属登录还在的账号（与日程提醒同一个口径）。
- 触发：日历 / 通讯录落库（`pim_stored`）、登录连上、退出或移除登录、回到前台、开关变化；2 秒内的触发合并成一轮，同一种数据同时只跑一轮。开关关着时交 `{"enabled":false}` 让原生壳清一次，之后不再打扰它。
- 行的换算在内核（`system_sync_events.rs` / `system_sync_contacts.rs`，原生壳只照着写列）：全天事件放 UTC 零点；重复规则转 RRULE（`pim/rrule.rs`），农历等写不成的规则丢掉、该事件只剩第一次；单次覆盖是例外行；任务、提醒（本程序自己弹通知）、联系人照片、群组卡片、只在「信任的发件人」里的卡片不写。改换算方式时把 `MAPPING_VERSION` 加一，已写进系统的行会全部重写。
- 权限在同步时没了（用户在系统设置里收回）：原生壳报 2274 / 2276，内核把开关关掉。

## 服务器端删除

平时靠 Email/changes 的 destroyed 删除本地邮件。cannotCalculateChanges（离线过久 state 被回收）时重新引导只拉最新一批，离线期间在别处删掉的邮件不会出现在增量里，所以重新引导后调 `reconcile_emails`（`core/syncer/reconcile.rs`）：分页 Email/query 取服务器全部 id（只取 id），与本地对比删除多余的；id 没取全时不删。另外启动 1 分钟后每账号每 24 小时对账一次（`reconciledAt:<账号>`，`core/app/signin_connect.rs`）。日历/通讯录/网盘的重新引导是整表替换，没有这个问题。

## 按 id 读单个对象

本机没有就向服务器取：邮件 `ensure_email`（按 id 取元数据，不写 state，`LocateEmail` / `GetEmail` / `FetchBody` 都走），日程与联系人 `resync_pim_type` 增量同步后再读一次。
