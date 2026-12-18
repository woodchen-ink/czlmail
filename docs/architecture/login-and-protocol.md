# 登录、会话与协议层

路径相对 `desktop/`，`core/` = `rust-core/src/`。界面方法名（PascalCase）是前后端契约。

## 登录

主登录是 **服务器 + 邮箱 + 应用专用密码**（Basic 认证），次要入口是浏览器 OAuth（`core/app/signin.rs` 的 `password_sign_in` / `oauth_sign_in`，两者都先连通再写密钥库，错的凭据不会存进去）。

理由：Stalwart 把认证委托给外部 IdP（OIDC 后端模式）时只做令牌校验，不会把用户重定向到 IdP，也没有用户主密码，只认本地签发的 App Password——其 OAuth 登录页要填的也是它。绕浏览器不增加安全性，只增加失败点（动态注册、回环端口）。

- OAuth 默认按邮件服务器公布的授权服务器走（动态注册）。Stalwart 配了 OIDC 目录时公布的授权服务器仍是自己，授权页只认本地密码、不会跳转外部 IdP；这时登录页「单点登录」填 IdP 地址 + 客户端 ID，直接向 IdP 授权，邮件服务器校验 IdP 令牌（与 Bulwark 相同）。IdP 上需建公开客户端（无密钥、PKCE），回调 `http://127.0.0.1:47821~47824/callback`。
- 会话恢复按 `cfg.issuer` 重新发现（`core/app/signin_connect.rs` 的 `oauth_credentials_from_store`），不能按邮件服务器公布的授权服务器。
- 登录自动配置（`core/app/signin_hint.rs` 的 `discover_sign_in`）：服务器地址输入后查 `https://<主机>/.well-known/czlmail.json`，再查上级域名（`mail.example.com` → `example.com`，跟随 HTTPS 跳转，不降级到 HTTP），内容 `{"version":1,"oauth":{"name","issuer","clientId"}}`，找到就显示「使用 XX 登录」。只走 HTTPS，不用 DNS TXT（可被劫持）。
- OAuth 路径：RFC 9728 资源元数据找授权服务器（`core/auth/metadata.rs`）→ RFC 7591 动态注册（`core/auth/register.rs`，公开客户端，注册时申报与授权请求相同的权限：Stalwart 把动态客户端限制在注册时申报的范围内，不申报时授权页报 `invalid_scope`；授权服务器、回调地址与申报的权限都不变时复用，配置里的 `clientScopes` 记着申报过什么，没有这个字段的旧注册在下次登录时重新注册一次）→ PKCE + 回环重定向（`core/auth/flow.rs`，候选端口 47821–47824，都被占用时用临时端口）。可取消（`CancelSignIn`）；取消句柄按代次归属（`core/app/signin_runtime.rs` 的 `begin_flow` / `end_flow` / `cancel_flows`），被中止的旧流程不会擦掉新流程的句柄。
- 连接失败由 `classify_auth_failure` 调 `probe_session`（`core/app/session_guard.rs`）向会话地址补一次请求归类：2060 凭据错 / 2061 非 JMAP 地址 / 2062 不可达 / 2063 服务器异常 / 2064 OAuth 令牌被拒 / 2065 令牌续不了期 / 2020 密钥库里没有凭据 / 2066 网关还没有上游邮箱（网关对没有邮箱的用户回 403 problem JSON）。401 才是凭据错；403 在登录时按凭据问题提示，但不算「登录失效」。

### 多登录

- 会话状态（配置、会话、失效原因、授权流程）挂在 `SignIn` 上（`core/app/state.rs`）：`State.primary` 是主登录，`State.extra` 是附加登录，增删改在 `core/app/signin*.rs`。
- 访问服务器一律经 `App::route(本机账号id)` 拿 `Route { sign_in, session, server_id }`：直接拼 JMAP 请求用 `server_id`，同步器方法仍收本机账号 id。本机账号 id 格式见 `core/accountid.rs`（`<前缀>~<服务器id>`，主登录无前缀，与服务器一致）。
- 只跟主登录走：模板、AI / MCP 设置、信任通讯录、笔记、正文回填（`personal_account_id` 只认主登录，取会话 `primaryAccounts` 指向的个人账号，旧缓存没记时才退回第一个）。覆盖所有登录：写信身份、自己的地址（`core/app/own_addresses.rs`）、通知与静音、未读汇总、日程提醒、收件人目录、MCP、iOS 推送。
- 某个账号的登录名用 `username_for(账号id)`；`username()` 只给跟主登录走的功能用。

### 附加登录跨设备同步

`core/app/signin_sync.rs`，设置 → 账户最后一行，每台设备输一次同步口令。

- 口令经 Argon2id 推导密钥（`core/syncseal.rs`，密文格式与旧版逐字节兼容），每条密码 AES-GCM 加密、附加数据是同步键（同 account-settings 的登录键），网盘 `sign-ins.json` 只存盐、参数与校验密文；本机密钥（系统密钥库条目 `sign-in-sync-key`）记着主登录，主登录换人即作废。
- 逐条后写胜，本机记录 `syncedSignIn:<同步键>`（添加 / 重新登录时刷新，移除留墓碑，时间至少比原记录晚一秒；本机没开同步时记成时间 1，只影响本机）；远端较新的条目在本机加上（有密码就后台连，浏览器授权的加成「已退出」，令牌不同步）、移除或更新密码。退出登录只影响本机。
- 网盘条目不全信：配置对不上同步键的忽略（防改地址骗密码），读不懂的原样保留，只有空条目是墓碑；远端较新的条目在本机做成后才记进本机记录；开启前就有的登录记成最早，本机被拒的密码不外传，会话连着时新密码先核实再换。
- 重设口令先写网盘再存本机密钥；网盘文件列表没引导过时显示「正在读取」、不新建口令（2175），不在设置页里抢着全量拉取；口令在别的设备改过（盐不同）时停止同步等输入新口令；文件损坏时只能重设。错误码 2185–2189、2168、2175。

### 登录失效

`core/app/session_guard.rs`。只认服务器明确的拒绝——会话地址回 **401**，或授权服务器拒绝续期（`core/auth/rejected.rs`：令牌端点回 400/401 且不是 temporarily_unavailable / server_error）。断网、超时、5xx、403 都不算，照常退避重连。

- 会话的 HTTP 客户端外面包一层 `auth::Watch`，任何请求出现 401 或续期被拒只是迹象，再由 `Guard::suspect` 向会话地址核实一次（同一时刻只跑一个核实）；OAuth 核实前先 `Credentials::mark_stale` 强制续期（令牌被服务端提前作废时本地看它还没过期），续期也被拒才算失效。
- 确认后 `App::require_sign_in` 停同步、置 `SessionStatus.signInRequired`（`core/app/session.rs`）、发 `session:sign-in-required` 与系统通知；**配置、密钥库、缓存库都不动**。界面（`frontend/components/sign-in-expired.tsx`，挂在 `app/page.tsx`）弹窗给「重新登录 / 重试连接 / 稍后」：重新登录是带预填的登录页（可返回继续看缓存），重试走 `RetrySession`，稍后留一条常驻提示。
- 共享账号与个人账号共用一份凭据，失效是整个会话的事，不分账号。
- 启动时恢复会话失败且不是凭据问题（开机时网络没好）由 `restore_with_retry`（`core/app/signin_connect.rs`）退避重试（5 秒起、上限 5 分钟），不提示重新登录。

## 协议层

JMAP 客户端是自写的 `core/jmap/`（会话、请求与结果引用、并发限额、blob 上传下载、EventSource 推送、可插拔认证），没有第三方 JMAP 库。覆盖 Core / Mail / MDN / S-MIME，以及 Calendars、Contacts、FileNode：这三类不写强类型结构体，对象保持 `serde_json::Value` / `RawValue`，读时抽字段、写时只发补丁，不丢不认识的属性。

新增对象类型在 `core/jmap/request.rs` 的 `DataType` 加一项并登记能力（`capabilities()` / `method_requires`）。功能按**账号级**能力判断（`core/capability.rs`），网关上游状态也放在账号级能力里（`core/upstream.rs`）。

Stalwart 的实现细节（均实测）：

- 重复规则是 JSCalendar 2.0 草案的**单数 `recurrenceRule`**，写复数 `recurrenceRules` 报 invalidProperties（写入见 `core/app/calendar_write.rs`）；解析两种都认（`core/pim/event.rs` 的 `Event::rules`）。
- 事件还没有 `recurrenceOverrides` 时，`recurrenceOverrides/<id>` 这种 JSON Pointer 补丁会失败，必须整体写入对象；已有时才能按路径补丁（`patch_override`）。
- FileNode 两套写法：0.16 是旧草案（不带 blobId 即目录，媒体类型 `type`）；1.x 是新草案（创建时必填 `@type` = File/Directory，媒体类型 `mediaType`，发 `type` 报 invalidProperties）。调用方一律按旧写法组织对象，由 `core/syncer/filenode_schema.rs` 在 `set_pim` 与笔记条件写入里按服务器改写（能力 `supportedNodeTypes` 或节点原文带 `@type` 即新写法，被拒时换写法重试一次）；删除目录带 `onDestroyRemoveChildren`。1.x 的 `mediaType` 只收不带参数的 `type/subtype`：空串或 `text/plain; charset=utf-8` 会让整个写入被拒，`adapt_file_node_write` 去掉参数，取不出合法值就不发这一项。
- `CalendarEvent/parse` / `ContactCard/parse`（能力 `calendars:parse` / `contacts:parse`）用于导入 ics/vcf。
- 共享账号可能被角色禁掉日历/通讯录；PIM 同步失败只记日志，不影响邮件同步。
- 正文两列都要按部件类型取（RFC 8621）：缺少某一种时服务器会拿另一种顶替。`htmlBody` 只收 `text/html`——否则纯文本邮件被当 HTML 渲染、换行全被折叠；`textBody` 只收 `text/plain`（`core/syncer/body.rs` 的 `join_body_values`），只有 HTML 时由 `core/htmltext` 转成文本再落库（`body_text` 是 FTS 索引的列，也是喂给 AI/MCP 的正文）。旧缓存两条补救：`core/store/query.rs` 读取时丢掉假 HTML（`body_html == body_text` 且不含标签）；`Store::backfill_body_text`（`core/store/backfill.rs`）启动 30 秒后整库跑一次把 HTML 源码的 `body_text` 重写成文本（标记存 `app_settings`，只跑一次）。
