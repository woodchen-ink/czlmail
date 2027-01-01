# 邮件功能

路径相对 `desktop/`，`core/` = `rust-core/src/`，前端文件相对 `desktop/frontend/`。界面方法名（如 `ListUnified`）是前后端契约。

## 列表与视图

- 列表签名标记（`SignatureMark`，在日期旁、回形针边上）按核签结果着色：绿有效 / 黄可疑 / 红签名后被改 / 灰未知；多封的会话行不标（签名只属于其中几封）。结果经 `lib/signature-status.ts` 与阅读栏共用，存 localStorage `czlmail.signatures.v2`（最多 3000 条；旧键里的 invalid 迁移时丢弃，旧版把读不懂的签名也记成 invalid）。列表在后台核对屏幕上的签名邮件（每次下载整封原文，后端不缓存），所以只核对 2MB 以内、不是自己发的，手机上不核对；行卸掉时没开始的任务取消，出错按 1 分钟起翻倍（上限 30 分钟）重试，`session:connected` 时立即重试。
- 验证码与附件名：列表行在摘要下方按需多一行标签——验证码（点击复制）与附件名（最多两个 + 「+N」，回形针挪到日期旁）。验证码由 `core/otp.rs` 按「关键词附近的 4–8 位数字或含数字的大写串」认出，主题优先，排除年份、金额、日期、电话段；宁可漏认不误认，不落库，读出摘要 / 详情时现算（`fill_code`）。附件名来自元数据同步时 bodyStructure 的 `name`（`emails.attachment_names`，NULL=没取过），旧缓存由 `syncer/attachment_names.rs` 的 `backfill_attachment_names` 在连上后补齐；与打开邮件时写入的 `attachments_json`（带下载信息）是两列。
- 文件夹类别 `kind`（`core/store/mailbox_kind.rs`）：服务器 role 优先，缺 role 按整名识别常见命名；已有服务器声明的类别不再按名推断。
- 统一视图（侧栏「全部账号」，多于一个账号时出现）：各账号同类系统文件夹合成一个列表，另有「未读」（默认是垃圾邮件/已删除/已发送/草稿/已计划之外的未读）。`ListUnified`（`core/app/unified.rs`）翻页时每个账号先补齐自己的 [offset, offset+limit) 再按时间合流，合并页不会漏掉缓存少的账号的邮件；不做置顶。「未读」由 `syncer/page.rs` 的 `fill_unread_page` 按「这些文件夹里、没有 `$seen`」向服务器补，只问没缓存全且有未读的文件夹（角标是服务器的 unreadEmails，不补就对不上）。
  - 设置 → 账户 → 可访问的邮箱可把共享账号移出统一视图（`unifiedExcludedAccounts`，侧栏条目与未读数同步排除），用于出站归档这类平时不看的邮箱；统一搜索仍覆盖全部账号。
  - 「未读」看哪些文件夹可逐个改（侧栏右键「未读」/ 设置 → 筛选文件夹，`core/app/unread_folders.rs`）：默认是 `UNREAD_SKIP_KINDS` 以外的全部，`unreadFolders` 只存与默认不同的「本机账号 id/文件夹 id」（只存本机，读写时去掉已不存在的），侧栏未读数、`unread` 视图与默认范围的筛选文件夹共用这一个判断（前端 `lib/unread-folders.ts`）。
  - 邮件 id 可能跨账号重复：列表、选中、多选、乐观更新一律用「账号/id」键（`lib/email-key.ts`），写操作按账号分组提交，摘要都带 `accountId`。新写的信用设置 → 写信「默认写信账号」（`defaultComposeAccount`，只存本机，空为主登录的个人账号；按账号展开的行用那个账号），回复/转发/续编草稿用原邮件的账号（`ComposeDraft.accountId`，引用的 blob 只在该账号可用）；搜索走 `SearchEmailsScoped*`；「移动到」只在所选邮件同属一个账号时出现。
- 账号先后（设置 → 账户 → 可访问的邮箱里拖动，`core/app/account_order.rs`）：`ListAccounts` 按它排，侧栏、统一视图、写信身份跟着变；主登录可以排到后面，所以「主登录的个人账号」一律用 `App::personal_account_id`（`core/app/state.rs`），**不能取列表里第一个个人账号**。
- 筛选文件夹（`core/app/smart_folders.rs`）：「全部账号」里「未读」下面，条件 = 未读 / 待办旗标 / 标签（任一）/ 附件 / 发件人 / 账号 / 范围，view 是 `smart:<id>`；「未读」与筛选文件夹可接 `@<本机账号 id>` 只看一个账号（`lib/smart-folders.ts` 的 `isMixedView` 判断没有单一当前文件夹的视图）。列表与计数读本地缓存（`core/store/unified.rs` 的 `filtered_emails` / `count_filtered_emails`），打开时条件含旗标或标签的由 `RefreshSmartFolder`（`core/app/mail_refresh.rs`）让服务器按关键字补齐；设置里拖动排序记在每条定义的 `position`。只有一个账号时侧栏单独一节「筛选文件夹」。
- 会话在列表里合并为一行（列表查询带 threadCount），点开会话行或封数按钮即展开（同时只展开一个），按会话行那封的会话跨文件夹列出（`ThreadEmails`）、点选切换。
  - 只在回收站/垃圾邮件里的往来（按服务器 role）不列出也不计入封数，会话行本身在回收站里时才全列——否则删掉展开区里的一封后它还留在原处，看起来删不掉。
  - 会话行上的删除 / 归档 / 移动（含拖到侧栏文件夹，`DraggedEmail.member`）/ 垃圾邮件 / 标为已读作用于该会话在当前文件夹里的全部邮件（标为未读只标会话行那一封）（`onRows` + `conversationKeys`，文件夹视图按本地缓存找全，没有单一文件夹的视图只取列表里的），不询问、可撤销。
  - 展开区里的一封（点选或键盘走到，`ListNav` 返回 `NavTarget.member`，记在 `pickedMember`）只作用于它自己——会话行那封在展开区里也有一行、键相同，不能按 selectedKey 推断。Shift+Delete（`trashForever`）不经回收站彻底删除，每次确认。移走展开区里不在本文件夹的那封后，选中回到该会话在列表里的行。
  - 已发送/草稿/已计划的列表行头像与名字显示收件人（摘要带 `to`）；头像即选择按钮（悬停变对勾），进入多选后左侧出勾选列。
- 按会话显示可以关掉（`lib/conversation-view.ts`）：设置 → 阅读「按会话显示」（`conversationView`，默认开）是全部文件夹的默认，列表上方的按钮只改当前文件夹（localStorage `czlmail.conversationFolders`，只记与默认不同的；手机上不放这个按钮）。分组只在界面做（`threadRows(emails, flat)`），关掉后 `flatList` 让多选、未读判断都按单封算；草稿与已计划总是逐封。
- 按日期分组（设置 → 阅读，`listDateGroups`，默认关；`lib/date-groups.ts`）：今天 / 昨天 / 本周各天 / 上周 / 两周前 / 三周前 / 本月早些时候 / 上月 / 更早，每周从星期一起，列表开头连续的置顶邮件自成一组；组标题吸顶、可收起（只记在内存），收起的行不参与键盘移动与范围多选；列表开着跨过零点（定时器到下一个零点，窗口回到前台时再核对一次）会重新分组。**吸顶的标题要用不透明底色**（`bg-background` 上再叠 `bg-muted`）：亮色的 `--muted` 是半透明的。
- 邮件列表工具栏右侧平时是「立即同步」，列表滚过一屏后换成「回到顶部」；撤销入口只保留在操作提示与 Ctrl/⌘+Z。
- 托盘图标右上角画未读数角标（`core/tray_badge.rs`，内置 3x5 点阵数字，ICO 内嵌 PNG；`core/app/tray.rs` 交给宿主换图标），统计各账号收件箱未读、跳过静音账号（`core/app/unread.rs`）；同一个数经 `mail:unread` 事件 / `GetUnreadTotal` 画在左侧导航的邮件图标上。侧栏只有收件箱用红色角标（其它文件夹灰字），折叠的分组与共享账号名上显示其收件箱未读。

## 搜索

- 本地 FTS5 trigram 分词（`core/store/search.rs`，unicode61 无法切中文），短于 3 字回落 LIKE；结果按收件时间倒序，不按 bm25 相关度（用户搜单号是想看最新那封）。
- 全文索引不分大小写与变音符号（`remove_diacritics`，「novak」找得到「Nováková」），覆盖主题、摘要、已缓存正文与收发件人；发件人 / 收件人 / 主题条件 3 字起也走索引的列过滤。地址三列进索引的是从 JSON 取出的姓名与地址（原样索引 JSON 时键名会让「mail」命中全部邮件），所以 `rebuild` 只能在 `emails` 为空时用；短于 3 字的 LIKE 按原样比变音符号（在 SQL 里逐行折叠要数秒）。索引定义不占迁移编号，打开时按表与触发器定义判断是否重建（`store/migrate.rs`）。
- 范围与条件来自搜索框右侧的筛选面板（`search-filter-panel.tsx`、`lib/search-scope.ts`，后端 `core/app/search_scope.rs`）：范围存本机，默认除垃圾邮件与已删除外的全部文件夹（正打开着其中一类时那一类照搜），条件只在本次有效、切文件夹时清空，可以不输文字。
- 两段式：先出本地结果（`SearchEmailsScoped`），再调 `SearchEmailsScopedOnServer` 让服务端 `Email/query` 按同样条件检索（`core/syncer/search.rs` 的 `query_server`，超时或失败退回本地），命中而本地没有的补元数据进缓存后合并——本地只有最近 500 封与翻过的页，归档里的旧邮件只靠本地搜不到。服务端命中的不再用本地 LIKE 重筛文字条件（只认 ASCII 大小写，会丢掉 Привет / Novák）。
- 搜索中 `reload` 是照原条件再搜一遍（`searchAgain`），不能按文件夹重载。搜索结果行标出所在文件夹（`mailboxIds`）。

## 邮件操作

- 回复的 `In-Reply-To` 用邮件头 Message-ID，不能用 JMAP id。
- 垃圾邮件操作同时打 `$junk` / `$notjunk` 供服务端学习（`core/app/mail_actions.rs`，与移动在同一个补丁里，撤销时一并还原）。
- 标签即自定义关键字（可见 ASCII，Stalwart 存成小写，`SetLabel` 也先转小写）；显示名与颜色是本机另记的定义（`core/app/message_tags.rs`，`app_settings` 的 `messageTag:<关键字>`，经网盘 `message-tags.json` 逐条后写胜、删除留墓碑），改名只改显示名。新标签的关键字由名字生成（去音调、转小写），汉字等转不成 ASCII 的字被丢掉时接名字的 8 位哈希（`工作` → `tag-<hash>`），撞上别的标签也先接哈希：编号只看本机，用编号会让两台设备各自新建的标签拿到同一个关键字。`junk` / `nonjunk` / `notjunk`（Thunderbird 不带 `$` 的垃圾判定）不当标签显示（`HIDDEN_LABELS`）。
- 待办旗标（设置 → 标签，默认关）：待办就是 `$flagged`（其它客户端显示为旗标或星标），完成时同一次 `Email/set` 去掉 `$flagged`、打上 `$completed`（没有标准关键字，同 Outlook 经 IMAP 完成后旗标消失；`set_task_flag`）；关着时 `$flagged` 照旧是星标。旗标模式下列表、右键、多选、阅读栏、快捷键 S 都走 `SetTaskFlag`，MCP `flag_emails` 取消时一并清 `$completed`。
- 固定即 `$pinned` 关键字（与 Bulwark 共用），列表查询（`core/store/query.rs`、`locate.rs`）先单独查出置顶的拼在前面，offset 按合并后的顺序计。
- 文件夹管理：侧栏右键 / 「文件夹」标题的 + / 设置页，共用 `folder-dialog.tsx`（后端 `core/app/mailbox_admin.rs`）；有 role 的系统文件夹不能改名移动删除。
- 右键菜单照搬 Bulwark：邮件行（`email-context-menu.tsx`，右键的邮件在多选中时作用于整个多选）与文件夹（标记已读 / 新建子文件夹 / 重命名 / 移动 / 导入 / 拉取全部 / 清空 / 删除 / 刷新）。「将文件夹标记为已读」「清空文件夹」在服务端按 Email/query 每批 500 处理（`core/syncer/mailbox_bulk.rs`），覆盖本地未缓存的邮件；清空与 Bulwark 相同是彻底删除，界面二次确认。
- 复制邮件/会话链接：`czlmail://email|thread/<账号>/<id>`，Windows 启动时登记协议（HKCU），`core/app/open_requests.rs` 解析后交界面打开；会话链接打开其中最新一封，只含服务器 id 不含邮件内容。
- 过滤规则：`core/sieve/` 生成脚本，元数据块与 Bulwark 相同；非编辑器生成的脚本只能用原始 Sieve 编辑器。
- 导入 .eml / .zip（`core/app/mail_body.rs`）：单封 64MB（按实际读出的字节数算，不信 zip 头，防压缩炸弹），一个包最多 20 万封；读文件在阻塞线程上逐封交给导入，不把整个包展开进内存。
- 导出为 .zip（同文件，`ExportEmails` / `ExportMailbox` / `ExportMailboxes`）：多选、会话行、文件夹右键与「全部账号」里一类文件夹的右键；每封一个 .eml，文件名「日期 时分 主题」（本机时区，重名加序号），统一视图按账号分子文件夹。整夹导出列的是服务端的全部邮件（`core/syncer/raw.rs` 的 `mailbox_message_refs`，**一直取到服务器给不出新邮件为止**，不按「这一批不满」收尾：服务器可以把单次查询的上限收得比请求的小）；同时下载 4 封、逐封流式写进压缩包，下载失败的跳过并在结果里计数，一封都没成时不留空包。进度经 `mail:export-progress` 事件（已处理、总数，每 20 封一次）显示在提示里，提示上的「取消」调 `CancelExport`（把取消代次加一，进行中的导出发现代次变了就停下并删掉写了一半的包）；进度与取消都不区分是哪一次导出，所以界面同一时刻只跑一个（`runExport`）。
- 界面没有自己菜单的地方不弹 WebView 自带的右键菜单（`lib/native-context-menu.ts`），输入框、可编辑区与选中的文字除外。

## 阅读

- 夹在正文之间的内嵌媒体（`core/syncer/body.rs` 的 `inline_media_html`）：RFC 8621 把 multipart/mixed 里内联的图片、音频、视频只放进 `textBody` / `htmlBody`、不放进 `attachments`（iPhone 发照片就是这样，多半没有 Content-ID）。画得出的图片按部件顺序拼进 HTML（没有 Content-ID 的用 `czl-part-<partId>@local`），存为 inline 附件；HEIC、TIFF、音频、视频作为普通附件列在附件栏。旧缓存缺这类图片时（`core/store/query.rs` 的 `missing_inline_media`，看 multipart/mixed 这类容器里直接放着的图片与整封只有一张图片的邮件）读出来算正文未取、重新拉一次；**`FetchBody` 返回的一律报 `bodyFetched`**，否则服务器结果对不上时界面一直重拉、回复也不动。
- 附件与文件的类型图标共用 `lib/file-icon.ts`（先看扩展名，认不出再看 MIME）：只有 PDF、文档、表格、演示、图片上色，用 `globals.css` 的 `--file-*`（取自 `--event-*`），其余靠图标形状区分。
- 阅读工具条的文字按工具条自己的宽度逐个收起（`lib/use-toolbar-labels.ts`，`collapse` 序号小的先收）：在 ResizeObserver 回调里直接改 `data-collapsed`，不走 state；这些按钮只过渡颜色，`transition-all` 会让量到的宽度是旧的。只剩图标还放不下时，按 `email-toolbar.tsx` 的 `OVERFLOW` 顺序把按钮藏进「更多」菜单（`data-overflowed`，菜单打开时读一次），不出横向滚动条；回复、删除与「更多」一直在。新增按钮要同时给菜单项。
- 应用内预览只剩图片与纯文本；PDF 交给系统程序（WebView2 的 PDF 查看器加载不了应用自己提供的本地资源）。
- 附件栏在正文上方，整块可点：落地到附件目录后用系统程序打开（Windows 走 ShellExecute，不经 cmd，`core/platform/open.rs`）；文件名由后端按邮件缓存决定，不接受前端传入；可执行类扩展名（`dangerous_ext`，`core/app/attachment_local.rs`）只在文件夹中选中不运行；写入 Zone.Identifier。
- 阅读栏正文上方只留一行操作：左侧 AI 翻译/总结，右侧信任图标（悬停说明已加载远程内容）与「退订」按钮；退订信息由 `useListHeaders` 取一次，同时交给 `EmailBanners`（只剩日历邀请与回执请求这类需要处理的横幅）。
- 退订：取正文时一并取 `headers` 解析 List-Unsubscribe 存 `emails.list_unsubscribe`（NULL=未检查，旧缓存打开时补查）；一键退订（RFC 8058）> mailto 退订邮件 > 打开网页（`core/app/mail_extras.rs`）。已读回执请求（Disposition-Notification-To）与退订信息一起从邮件头解析，服务器无 JMAP MDN，回执发纯文本邮件并打 `$mdnsent`。
- 日历邀请：text/calendar 附件交服务器 `CalendarEvent/parse`，按 UID 找本地事件。
- 日程建议（`components/meeting-suggestion.tsx` + `lib/meeting-parse.ts`，设置 → 阅读「识别邮件里的日程」`meetingSuggestions`，默认开）：本机按规则从正文认出会议的日期时间、地点、会议链接，正文上方卡片提示冲突、一键加入日历或带预填打开新建面板（`calendarOpen` 的 `prefill`）。邮件写了时区按该时区读墙上时间，与本机不同时按那个时区存；中文里的 CST 是中国时间，没写时段的「N点」要挨着日期才算，`9.30` 式时间只在捷克语 / 德语正文里认。只认这封自己写的部分：HTML 里有引用容器（blockquote、`div.czl-quote`、Gmail / Thunderbird / Yahoo 的引用、Outlook `#appendonsend` / `#divRplyFwdMsg` 之后）时去掉再转文字（`withoutQuotedHtml`），文字里从 `>` 行、各语言归属行（「On … wrote:」「在 … 写道：」…）、Outlook 头块、转发 / 原始邮件分隔线起截掉；由星期几、「明天」推出的日期要有会议用词或在主题里才算，紧跟在日期后的星期几只是注明（曾把引用归属行「2026/12/14周一 18:35」认成下周一的日程）。邮件提到的人只写进说明不加参加者（否则服务器发邀请）；带 .ics 时服务器能解析就让给邀请横幅，解析不了（无日历的账号、网关、.eml）才从文件取。两者经 `loadInvite` 共用在途请求；写回复时盖着的原邮件里不显示。回归 `pnpm test:meeting`。
- 收件人一栏照 Bulwark：地址是可点的 `AddressChip`（发件人的名字也是），自己的显示「我」，点开弹出完整邮箱（复制 / 写邮件，不是自己时另有「添加到通讯录」/「编辑联系人」：每次点开经 `ContactsWithEmail` 按地址精确找联系人，只在 Trusted Senders 里的卡片不算；表单与通讯录模块同一个 `ContactEditor`，放在对话框里，新建时预填地址与拆开的姓名，存进这封邮件所在账号的默认可写通讯录，没有时用主登录的个人账号，见 `contacts/contact-from-address.tsx`）；「查看详情」跟在收件人同一行右侧。详情面板（`email-details.tsx`，默认收起）地址一律写全并标出自己的；认证与垃圾评分由 `GetHeaderInfo` 现取邮件头解析（`core/syncer/header_info.rs`，不落库）：Authentication-Results / X-Spam-Status **只取最上面一条**（下面的可能是发件方伪造的），缺 SPF 时退回 Received-SPF；投递地址取 Delivered-To / X-Original-To（密送、邮件列表转来的邮件只有这里看得出）。
- 打开 .eml（`core/emlfile/` 用 mail-parser 本地解析，**不经过邮件服务器**，离线可用）：入口是文件关联（`open_requests.rs`；Windows 只进 OpenWithProgids 不抢默认，macOS 在 `src-tauri/Info.plist` 声明 Alternate）、拖进窗口（写信面板开着时它先接管为附件）、邮件里的 message/rfc822 附件（解析不了才交系统程序）。解析结果存内存（`core/app/eml.rs`，最多 16 封且合计 256MB，挤掉后报 2450），邮件 id `eml:<原文摘要>`、第 i 个部件 blob id `eml:<摘要>:<i>`，原文 blob id 同邮件 id；同一份原文同一个 id，译文缓存复用。读邮件、`/czl-blob`、附件落地/另存、导出与原文、验签、查看详情、退订头都按 `eml:` 前缀分支，邀请横幅与已读回执不出现（`mdn_sent` 置真）。界面是阅读栏的 `file` 模式（只有回复、全部回复、转发、关闭），回复转发前 `uploadFileParts` 经 `TransferAttachments`（同账号时只传 `eml:` 部件）把引用的部件上传到写信账号。错误码 2450 已关闭 / 2451 不是邮件 / 2452 太大或读不了。

## S/MIME

- 收信验签（`core/smime/`）：签名先经 `ber.rs` 把 BER（Outlook / Apple Mail 的不定长编码，可能只在里层）转成 DER，已是 DER 的部分逐字节保留；外层 `x-pkcs7-signature` 与签名部件 `pkcs7-signature` 视为相同。`invalid`（红）只表示摘要或签名对不上，读不懂的格式（MIME / CMS 损坏、缺签名者证书）是 `unsupported`（灰）。
- 发信签名在桌面用 Windows 个人证书存储或 macOS 系统钥匙串（`smime/system.rs` 经 `rust-platform-ffi/src/cert_store`，私钥由系统持有，不导出，不同步）。
- 手机上取不到系统里的身份，改为在设置 → 发件身份 → 数字签名里导入 .p12 / .pfx（`smime/imported.rs`，`core/app/smime_api.rs`）：私钥转 PKCS#8 与证书链一起存进系统密钥库（服务名同登录凭据，条目 `smime-imported:<指纹>`，另有 `smime-imported` 记指纹清单），签名在内核里做；选择器复制进缓存的文件导入后删除。错误码 2407 密码不对 / 2408 文件不能用 / 2409 证书不能签邮件 / 2410 密钥库读写失败。

## 写信

- 收件人候选（`core/store/contact.rs` 的 `search_correspondents`）：往来地址的显示名取出现次数最多的，一样多取最近的，含「@」的排最后（以前是 `MAX(name)`，一封怪名字的邮件就能盖过真名）；只来自往来记录的候选带 `recent`，可以用 × 或 Delete 移除（`HideRecipient`，本机设置 `hiddenRecipients` 记地址与时间，不同步），这个地址再出现在更新的邮件里时回到候选中。
- 写信是详情栏里的 `compose/compose-pane.tsx`（TipTap `rich-editor.tsx`）：发件身份先按 `fromCandidates` 匹配（回复/转发 = 原邮件的收件人、抄送、密送、发件人，对方写给哪个地址就用哪个回；续编草稿 = 草稿发件人），匹配不上再按默认身份（设置 > 登录地址 > 首个）；4 秒防抖存草稿（空内容不存，关闭时清掉空草稿；保存排队执行，并发时两次都拿旧 id「建新删旧」会留下孤儿草稿）、分开发送、定时发送（服务器 maxDelayedSend>0 才显示）。
- 每次保存后 `SaveDraftRefs`（`core/app/compose.rs`）读回新草稿的附件，面板把附件与内嵌部件改指向新草稿的 blob（`compose-pane.tsx` 的 `rebindBlobs`：先按 cid+名称+类型，再按名称，最后同类型时按顺序，对不上的保持原引用）：czlmail-gateway 的部件 blob id 按邮件编号，旧草稿一删旧 blob 就 `blobNotFound`。
- 发送必须写 From 头（`core/syncer/compose.rs` 的 `build_email` 取所选身份），服务器不会按 identityId 补；漏写会发出「无发件人」的邮件。
- 签名取自 JMAP Identity，支持 HTML（图片等）；按 RFC 3676 `-- ` 分隔（设置可关）。签名与引用不进编辑器：发送/存草稿时拼成「正文 + div.signature + div.czl-quote」，重新打开草稿用 `splitDraftHtml` 拆回。
- 「签名」菜单（`compose/signature-block.tsx`）：给所选身份加 / 改签名（与设置页共用 `signature-dialog.tsx`）、这一封借用别的身份的签名（`ListSignatures` 跨登录列出）；服务器不让改身份时报 2442，签名只用在这一封；续编草稿时草稿里的签名与身份的不同就照草稿用。
- 「我的签名」（`core/app/signature_library.rs`）：与身份无关的签名库，本机 `app_settings` 的 `signature:<id>`（空值为墓碑），经网盘 `signatures.json` 逐条后写胜；单个限 256KB（2177），名称必填（2178），同步文件损坏 2169。写信时在签名菜单里按这一封选用（`SignatureOverride` 带 `libraryId`），续编草稿按内容认回是哪一个。主登录换人时与标签定义一起清掉（`ensure_cache_owner`，`core/app/signin_connect.rs`），否则会同步进新人的网盘。
- 引用可删除 / 编辑（`compose/quote-dialog.tsx`，`lib/html.ts` 的 `quoteContent` / `withQuoteContent`）：只改 blockquote 里的原文或转发信息之后的部分，外层 `div.czl-quote` 与引言行不动。存草稿始终带上全部内嵌部件（「建新删旧」会让没带上的部件 blob 失效，撤销后发送报 blobNotFound），只在发送时去掉不再被引用的。
- 「预览发出的邮件」（`compose/send-preview.tsx`）：把 `buildRequest()` 拼好的整封 HTML 放进 `EmailBody` 显示，按自己写的信处理（远程图片放行）。
- 写信跨登录（`core/app/compose_identities.rs`、`compose_transfer.rs`）：发件人下拉 `ListComposeIdentities` = 写信账号的身份 + 其它登录个人账号的身份，按账号分组（组名 用户/邮箱名 · 服务器；只有一组时是单列表）。选了别的账号的身份，面板先 `TransferAttachments`（从原账号下载再上传，超目标服务器上限 2441，失败 2440 并退回原发件人）把附件与内嵌部件搬过去，之后草稿 / 发送 / 定时发送都用新账号；草稿换账号时请求带 `draftAccountId`，新账号存好（或发出）后后端删原账号里的旧草稿。
- 编辑器段落不留间距、空行是空段落（同 Outlook）；发出去的正文经 `editorHtmlToEmail` 给 `<p>` 写内联 `margin:0`、空段落填 `&nbsp;`，续编时 `emailHtmlToEditor` 还原；纯文本进编辑器用 `textToEditorHtml`（空几行留几个空段落）。设置里可视化编辑的签名保存时同样处理，源码模式原样保存。工具条在写信面板里吸顶（`stickyToolbar`，光标滚动让出工具条高度）。
- 写回复 / 转发时，原邮件以只读阅读栏（`EmailView` 的 `reference`）盖在侧栏与列表上（`PaneLayout` 的 `overlay`，右边界对齐写信栏，下面两栏不卸载），译文缓存照常自动显示；来源是草稿的 `replyTo` / `forwardOf`，草稿箱续编的回复按 In-Reply-To 在会话里找（`findOriginal`）。「原邮件」开关存 localStorage `czlmail.compose.sourcePanel`，窄屏与专注阅读时不显示。
- 写信面板接管系统拖入的文件（`AttachPaths`；面板不可见时不接管，此时拖入的 .eml 在阅读栏打开）；回复/转发/续编草稿带上原邮件 cid 内嵌部件（`inlineParts`，发出时 disposition=inline、cid 不带尖括号），写信预览把 cid: 换成本地 blob 地址。
- 正文图片（`compose/resizable-image.ts`、`inline-images.ts`、`editor-clipboard.tsx`）：选中后四角拖拽按比例缩放，尺寸写进 `<img width height>`；只有图片的剪贴板（截图）粘贴进正文（高分屏按屏幕上的大小），右键菜单（剪切 / 复制 / 粘贴，拼错的词仍是拼写菜单）与 Shift+Insert 经 `navigator.clipboard.read()` 读剪贴板——壳只放行 ClipboardRead 这一项权限（`src-tauri/src/window.rs`），否则 WebView2 弹浏览器式授权条。粘贴的图片先以 data: 显示，后台 `UploadInlineImage`（只收 png/jpeg/gif/webp/bmp，类型以内容嗅探为准，2074 / 2075）传到发件账号后文档里换成 `cid:<hex>@czlmail`，作为内嵌部件随信发出（data: 地址的图片 Gmail、Outlook 多不显示）；发送等上传完成，传不上的保持 data:。粘贴后又删掉的图片不随信发出：存草稿时也不带，保存后丢掉「保存时已有、请求里没带」的部件（按这次请求判断，不按当前正文），撤销删除时用原图以同一 cid 重新上传；撤销粘贴再重做、同一张图粘贴两次，按记下的 data: → cid 换回。
- 收件人输入是标签式（回车/Tab/逗号/分号确认），候选 = 各登录的同邮局目录（Principal/get，`core/app/mail_directory.rs`，按服务器+账号 10 分钟缓存、失败负缓存 1 分钟，锁外并行查，description 短时作姓名）+ 通讯录 + 最近往来地址（最近 5000 封按出现次数）。
- 模板：`{{占位符}}`，未提供值的原样保留；删除留墓碑（90 天后清理）。跨设备同步走个人网盘 `CZL Mail/email-templates.json`（`core/app/drive_sync_templates.rs`），格式沿用 **Bulwark 的导出格式**（`type: webmail-templates`，另加 `deletedAt`），两边导出文件可互相导入；逐条按修改时间后写胜。保存/删除模板、网盘变化（含首次同步）时触发；合并结果与远端一致时不上传，避免推送回环。
- 信任发件人同时写入服务端「Trusted Senders」通讯录（Bulwark 同名约定，`core/store/trust_book.rs`），该通讯录的成员不受「信任通讯录联系人」开关影响；通讯录「全部」视图里不列它。
- 拼写检查（仅 Windows，`core/spell/` + `core/app/spell_api.rs`）：设置 → 写信选了语言时编辑器关掉 WebView2 的检查，经 Windows 拼写检查 API（COM，`rust-platform-ffi/src/spell.rs` 固定一条 OS 线程）按所选语言检查，任一语言认可就不标；右键给建议、全部忽略、加入词典（Windows 用户词典）、设语言（`<span lang>`，只认规范大小写的 BCP 47，Word 粘贴的 `EN-US` 不算）。选择存数据目录 `spellcheck.json`；Windows 报的带 `-x-` 私用子标记的语言（拼音词典 `zh-Latn-CN-x-ext`）不列出。**不要改 WebView2 Preferences 的 `intl.accept_languages`**：它就是 `navigator.languages`，会带偏界面的「跟随系统语言」。
- 键盘布局纠正（`lib/keyboard-layout.ts`，Ctrl+Shift+K）：把开着 US 布局打的捷克语换回来；设置 → 写信 →「捷克语键盘」存 localStorage，没设过时捷克语界面为 QWERTZ、其它为不使用（b2b、k8s 换算后像捷克语，会误报）；设置项只在捷克语界面、拼写检查选了捷克语或已开启时出现。

## AI

- OpenAI Responses API 流式（`core/app/ai_stream.rs`），`runAI` 前端封装；按钮只在 `enabled && hasKey && model && baseUrl` 时出现。阅读栏有「翻译」与「AI 总结」两个入口（`summarize` 任务）：总结流式追加显示在正文上方，不落库，关掉再点就是重新生成；翻译按钮在邮件已是目标语言（按文字系统判断）时不显示，总结按钮一直在。
- AI 请求的 TLS 只提供 X25519 与 P-256（`ai_stream::http_client`）：rustls 默认带后量子的 X25519MLKEM768，ClientHello 约 1.5KB 超过一个 TCP 段，ESET SSL Filter 这类 HTTPS 扫描与老旧企业代理会直接断开（只报 2304，时好时坏）。证书校验与 HTTP/2 不变，其它 HTTP 客户端不受影响。
- 思考档位（`reasoning.effort`）在设置里按任务分开配（横向平铺的 ToggleGroup，档位名一律用接口原词 auto/none/low/medium/high/xhigh/max）：翻译默认 `none`，润色/起草回复默认 `auto`。`auto` = 不带这个参数；`none` = 发 `none`，上游回 400/422 **或者返回了空正文**（思考吃掉全部输出，2309）时改为不带该参数重发；中间档照发不换，失败直接报错（`effort_chain`）。走通的那一档按 服务器+模型+设置 记在内存里。`off` 是旧写法，读出来按 `auto` 处理。**能不能关掉思考取决于模型**：有的上游明确拒绝关闭思考，有的收下 `none` 却把整段思维链当正文吐出来——后者在响应里认不出来，只能由调用方校验格式。
- 译文缓存在 `translations` 表（账号+邮件+语言，`core/store/translation.rs`），片段数不一致时重译。主题作为第一个片段一起翻译；缓存存 `{subject, segments}`（旧缓存是纯数组，只补译主题）。有译文缓存的邮件打开时自动显示译文。
- 翻译是原地替换：`lib/translate-html.ts` 取 HTML 文字节点分批（约 3000 字/批，3 路并行）交给 `translate_segments`（`core/app/ai.rs`），按序写回文字节点，标签与样式不动。
- 边收边替换：流式输出用 `parsePartialTranslations` 取出已闭合的元素，逐段写进 `live` 数组、700ms 节流推送；整批完成才写进 `result`。**译文不重建 srcDoc**：开始翻译时用 `seg.renderMarked` 把每段文字包进 `<span data-czl-tr=i>`（清洗器 `ADD_ATTR` 放行该属性）渲染一次，之后 `EmailBody` 的 `translated`（全量 `[序号, 译文]`）经 postMessage 交给桥接脚本原地写 `textContent`——srcDoc 一变整个文档连同图片都会重载，流式翻译时就是一直在闪。桥接脚本挂载后发 `ready`，父窗口在此之前发的补丁先攒着（握手状态用 ref，避免 effect 里 setState）。纯文本正文（`<pre>`）不参与流式更新，只在整批完成时重渲染一次。
- 片段以 `{"1":"…","2":"…"}` 编号送出、要求按编号返回（`numbered_segments` / `parseNumberedTranslations`）：用数组时模型为了中文语序会把文字挪到相邻片段、拆开或合并元素，数量一错整批作废。按编号回来多少用多少，解析先整体 JSON.parse，不成就逐对扫到第一处语法错（模型偶尔把 `:` `"` 写成全角）；缺的编号只把那几段再要一次，还缺就保留原文。全部失败才报错。

## 手机上的列表与阅读

- 默认列表是全部账号的收件箱。账号陆续到达（附加登录、共享账号晚一步）时，用户没自己选过列表（`pickedList`）就在到齐后换过去，正开着邮件或写着信时等关掉再换。
- 从通知、链接打开收件箱里的邮件不离开全部账号的收件箱（`planOpenEmail` 的 `unifiedHome` → `home`），返回时落在那里；不并入「全部账号」的账号、不在收件箱里的邮件照旧切到所在文件夹。桌面仍切到所在文件夹，列表要露出那一封。
- 删除、归档、移动正开着的邮件后回到列表，不跳下一封（列表与正文不同屏，跳过去等于替用户打开并标为已读）；撤销也只恢复列表，不打开它。
- 列表里不展开会话，点开是最新一封；往来在阅读页主题下的 `ThreadStrip` 里切换，还有别的未读时自动展开。会话行的操作作用于整个会话，从 `ThreadStrip` 切到的一封只作用于它自己（同桌面展开区）。
