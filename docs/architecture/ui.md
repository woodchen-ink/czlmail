# 界面约定

前端文件相对 `desktop/frontend/`。

## 通用

- 颜色全走 `globals.css` token；文件夹类别色 `--folder-*`、亮色正文纸面 `--paper`。
- 主题：跟随系统 / 亮 / 暗，存 localStorage，`<head>` 内联脚本首帧前挂 `dark` class；亮色中性色对齐 czl-skill 规范色板（`globals.css` 顶部注释）：`--muted` 承担 hover / 按下 / 展开态，取近黑 7% 透明度，hover 用 `hover:bg-muted`（有 `bg-card` 的卡片除外，见下）；`--accent` 是蓝色强调（未读点、拖放目标、链接），不是 hover；弱档字色 `--foreground-subtle`。
- 浅底（同色 10%～20%、选中底）上的标签小字用 strong 档：`--accent-strong` / `--destructive-strong` / `--success-strong` / `--warning-strong` / `--brand-strong`，明暗两套在浅底上都 ≥ 4.5:1；本色档只给图标、色点、边框与底色。成功 / 警告的本色 `--success` / `--warning` 取自 `--event-*`，浅底写 `bg-success/10` 这类透明度，不用 Tailwind 的 emerald / amber 色板类。
- 焦点光圈：`--ring` 与品牌同色相，不带透明度，对各级表面与选中底 ≥ 3:1，一律 2px（`focus-visible:ring-2 focus-visible:ring-ring`）；destructive 变体用不透明的 `ring-destructive`。`aria-invalid` 的错误外圈只在没有焦点时画（`aria-invalid:not-focus-visible:ring-*`），有焦点时是红边框加焦点光圈：Tailwind 里 aria 变体排在 focus-visible 之后，不加限定会盖掉焦点光圈。
- 可点击卡片悬停只换底色，不改边框、不加深阴影、不上浮：有 `bg-card` 的用 `hover:bg-card-hover`（`--muted` 叠在卡片上的实色），没有自己底色的用 `hover:bg-muted`。`--muted` 是半透明色，直接盖在 `bg-card` 上会换掉白底、透出页面底。
- 选中态：列表选中行与侧栏 / 导航当前项用 `lib/selection.ts` 的 `SELECTED_ROW`（只换 `--brand-soft` 底）/ `SELECTED_NAV`（再加 `--brand-strong` 字与图标），hover 是中性半透明 `bg-muted`，两者不共用一块灰；选中项悬停保持浅底，两个常量里 `hover:` 与 `dark:hover:` 都写了（ghost 按钮另有 `dark:hover:bg-muted/50`）。看板里正在编辑的任务卡同样用 `SELECTED_ROW`。
- 没有真实头像时首字母底色按地址哈希取 `--avatar-1..6`（`lib/avatar-color.ts`，色相取自 `--event-*`，亮色浅底深字、暗色深底亮字）。
- 吉祥物 Mu（`components/mascot/`，帧数据取自 czl-skill）只在收件箱为空时出现；柔和进出场是 `<html>` 上常挂的 `motion-soft`（`app/layout.tsx`）。
- 日历颜色：服务器给了就用（用户数据），否则取 `--event-1..6` token。
- Tailwind 类名必须完整字面量，不能拼接。
- `ui/tooltip.tsx` 的 Trigger 只在 `:focus-visible` 时因焦点打开：否则点过的按钮在窗口重新激活时会弹提示。

## 调用内核

- 界面经 `wailsjs/go/main/App` 与 `wailsjs/runtime/runtime` 调后端；桌面壳的 `src-tauri/src/boot.js` 在页面脚本之前装上 `window.go` / `window.runtime` 并转给 Tauri 命令（`bridge.rs` 的 `czl_call` / `czl_window` / `czl_open_url`），后端事件统一走 Tauri 事件 `czl:event`；移动端由 `lib/native-bridge.ts` 装上同样的对象。
- `wailsjs/` 是手工维护的契约（见 `wailsjs/README.md`）；内核的 `rust-core/src/app/coverage.rs` 检查 `App.d.ts` 里每个方法都已接上。模型是 class，传给绑定的对象要 `X.createFrom({...})`。
- 前端的 `/czl-*` 地址一律经 `lib/native-bridge.ts` 的 `localUrl()` 生成。
- 后端报错一律「错误码 + 英文」；界面经 `lib/api.ts` 的 `errorMessage` 按 `ERROR_MESSAGES` 显示本地化说明并带码，没登记的码原样显示（技术性错误保留原文便于对照日志）。新增用户能自己处理的错误码时在表里加一行，`test:i18n` 检查码在 Rust 源码里真实存在。

## 布局与状态

- 侧栏平铺全部账号：个人在「文件夹」、共享账号逐个列在「共享」下，不做账号切换器；多于一个账号时启动落在「全部账号 › 收件箱」。
- 模块常驻挂载（切换只隐藏），首次打开才挂载；模块间通信走 `lib/app-bus.ts`（navigate / compose / openEmail）。
- 三栏布局用 `PaneLayout`（react-resizable-panels），宽度按模块记忆；滚动容器用原生滚动（`ScrollArea` 是原生 div），Radix ScrollArea 在动态高度列表里滑块位置会算错。
- 本次运行的内存快照，只为显示快、内容照常向后端重读替换：头像（`lib/avatar-cache.ts`，object URL，进入可见区才取，最多 6 个并发、后进先出，滚走的不取）、最近 12 个文件夹列表（`lib/list-cache.ts`，搜索结果不记，切回时先摆出再按原深度静默重读）、阅读栏邮件（`lib/email-cache.ts`，选中时预热相邻几封）、正文高度（`EmailBody` 的 `layoutKey`，只给外层容器占位，iframe 仍从默认高度量，否则 100vh 版式每次多 16px）。信任状态不取快照：快照记着受信任时正文等这次核实回来再画，否则名单变了也会先放行远程图片。快照按账号 id + 邮件 id 记，Stalwart 的 id 很短会跨用户撞上：退出登录、主登录成功时 `clearSessionCaches` 全部清空，关掉头像时清头像缓存。
- 文字选择（`lib/app-selection.ts` + `globals.css`）：壳里（桌面 `boot.js` 装上 `window.runtime`，或移动端 `window.go`）首帧前给 `html` 打 `data-app-shell`，界面默认不可选；阅读栏、笔记阅读视图、联系人资料、弹窗 / 浮层 / 提示、`pre` / `code`、输入框与可编辑区可选（其中的按钮、Tab、菜单项仍不可选）；新的内容区挂 `data-selectable`，可整块 Ctrl/⌘+A 的再挂 `data-select-all`。Ctrl/⌘+A 在输入框外不全选整页，最近一次点在 `data-select-all` / `pre` 里时只选那一块。浏览器直开（`next dev`）保持网页默认。

## 手机界面

iOS 与 Android 同一套，断点与 `useCompact` 一致（< 768px），页面里不按平台分支。

- 底部模块栏固定 4 个（`BOTTOM_PRIMARY`：邮件、待办、日历、笔记，没开笔记由通讯录补），其余模块与设置收进「更多」，有新版本时红点挂在「更多」上。在邮件里再点一次「邮件」：先回到顶部，已在顶部就回到全部账号的收件箱（`mailHome`）。
- 层级用整页推入：`PaneLayout` 的详情栏与 `components/mobile-page.tsx` 的 `MobilePage` 都是盖住整屏（含底部模块栏、状态栏）的固定层（`FULL_PAGE`）。下一级页面从右推入、左缘侧滑跟手返回；写信、日程、任务这类单独的任务从底部升起（`from="up"`），不响应侧滑。`MobilePage` 关闭时内容立即卸载，退场的是静态副本：写信面板多活一会儿会在丢弃后又自动存一份草稿。
- 阅读、写信在底部放自己的操作栏（`components/mobile-mail/bar.tsx` 的 `ActionBar`，图标加文字）；多选不是整页，底部模块栏用 `useImmersive`（`lib/immersive.ts`）让出。顶栏用 `MOBILE_BAR` 与 `BarButton`（44×44），分隔线在内容滚动后才出现（`data-scrolled`，`pane-layout` 统一打上）。
- 跟手动画共用 `lib/touch-drag.ts` 的曲线与松手速度判定：侧滑返回 `use-edge-swipe`、文件夹抽屉 `use-drawer-drag`、贴底菜单下拖关闭 `sheet-drag`。
- 触感 `lib/haptics.ts` 只用在手势到位的那一下，由两端原生壳的插件方法 `haptic` 执行，旧壳没有这个方法时静默跳过；点 iOS 状态栏回顶部走 Capacitor 的 `statusTap`（`lib/status-tap.ts`）。
- 手机亮色下列表、阅读、写信铺在纸面色上（`.mobile-surface`），正文不套卡片、16px，纯文本用系统字体（`EmailBody` 的 `mobile`）；暗色界面里的亮色正文仍是一张白纸。
- 控件尺寸在 `globals.css` 的手机段统一抬高（按钮、输入框、勾选框的下限，输入框 16px），不逐处写；那是非分层规则，会盖过 `size-8` / `h-7` 之类的类名。下拉、右键与选择框菜单在手机上都是贴底弹层，同样由那里统一处理，组件照常用 `DropdownMenu` / `Select`。
- 提示条贴在底部操作栏上方、右边让出写信按钮（`ui/sonner.tsx`），键盘弹起时按 `--keyboard-inset` 上移；不放顶部，会挡住返回键。
- 手机的邮件列表与阅读页是单独的组件（`components/mobile-mail/`），与桌面共用数据、会话合并与操作；给邮件加新操作时两边都要有入口。手机布局按「在窄屏 `PaneLayout` 里」判断（`useMobilePaneNav() !== null`），桌面的单独窗口拉窄不算。
- 手势（`lib/use-list-gestures.ts`）：左滑露出归档 / 删除，右滑切换已读，长按进多选，顶部下拉同步。一次触摸只认一种，左边缘 24px 留给拉出文件夹列表；每个手势都另有可见的入口。

## 快捷键

- 动作表与默认键位在 `lib/shortcuts.ts`，`mail-shell` 按 `shortcutActionOf` 分发，帮助弹窗与工具栏提示都从这里取；用户改的键位只存与默认不同的部分，存 localStorage（跟着本机键盘布局走，不同步），设置 → 键盘快捷键只在桌面端出现。新增动作在 `SHORTCUT_ACTIONS` / `DEFAULT_SHORTCUTS` / `shortcutLabel` 加一项；Esc 固定不可改。
- 写信的「发送」也在这张表里（`send`，默认 Ctrl/⌘+Shift+Enter），邮件列表不处理它，写信面板经 `isSendShortcut` 读同一份；它在输入框里也生效，所以只收带 Ctrl / Alt / ⌘ 的组合键或 F1–F12，Alt+F10、Ctrl/⌘+Shift+K 不能给它。正文里在捕获阶段拦下、不交给编辑器（否则绑成 Ctrl+Enter 时 TipTap 先插一个换行再发出去）。
- 列表上下键按屏幕上的行走，下一行由 `EmailList` 的 `navRef`（`ListNav`）给出：落到会话行即展开（同点击），展开区里逐封走，离开就收起；会话刚展开、成员还没读回来时按 ↓ 先记下，成员到了再走到第一封。→ / ← 展开 / 收起会话，在会话里的一封上按 ← 回到会话行。

## 设置搜索

`settings/search-index.ts`，导航上方的搜索框，Ctrl/⌘+F。索引由 `settings/build-search-index.cjs` 从分区组件的 `<Row>` / `<SectionTitle>` 生成（`pnpm dev` / `build` 前运行，`search-index.generated.json` 不进仓库），分区按 `settings-shell.tsx` 的 `current === "…" && <组件 />` 与组件引用推出；新加的行不用登记，带行的组件没被任何分区渲染时脚本报错。不是 `<Row>` 的字段与按钮、仅桌面端的行、选项名写在 `EXTRA`。搜索匹配界面语言、英文与中文原文，忽略大小写与变音符号；跳转按翻译后的标题文字在内容区找 `data-settings-item`。

## 界面语言

- `lib/i18n/index.ts` 的 `LOCALE_TABLE` 是唯一来源（类型、校验、日期格式、选择器、跟随系统都由它推出），中文是源语言不需要词典。没选过语言时按系统语言列表取第一个支持的，都不支持用英文，跟随结果不写入偏好。
- 语言文件只有一套：后端自己展示的文案（系统通知、托盘菜单、文件对话框、iOS 推送扩展）也写 `t("中文原文")`，`rust-core/src/i18n.rs` 把同一批 json 用 `include_str!` 编进内核（`i18n/embedded.rs` 逐个登记），界面启动与切换语言时经 `SetUILocale` 告知后端。告知的语言存 `app_settings` 的 `uiLocale`，启动时缓存库一打开就先用（界面加载完之前的通知、托盘也不是中文）；界面在库打开前就告知了的由 `restore_ui_locale` 补存。
- 加语言 = `<id>.json` + `LOCALE_TABLE` 一行 + `i18n/embedded.rs` 一行（iOS 另在 `czlmail-mobile` 的 Info.plist 声明；现有 zh-CN / en / cs / ru）。`pnpm test:i18n` 查词典与登记，`cargo test -p czlmail-core backend_texts_translated` 查后端原文是否都有译文。
- 同一个中文词按位置要不同译法时（`已发送` 作文件夹名与作状态）用 `tContext("folder", "已发送")`，词典键 `已发送|folder`，缺省退回 `t()`；上下文是小写 ASCII 单词，`test:i18n` 查键都有对应调用。

## 日期与时间的写法

- 数字日期每种语言只有一种写法，规则在 `lib/date-text.ts`（纯函数，语言由调用方传入，`pnpm test:date-text`）：中文 `1970-09-02` / `09-02`，英文 `09/02/1970`，捷克语 `02.09.1970` / `02.09.`，俄语 `02.09.1970`；日与月固定两位（列表按列对齐），时刻一律 24 小时制。界面里用 `lib/format.ts` 的 `listDate` / `numericDate` / `dateTime` / `contactDate`（联系人日期可以没有年份 `--09-02`）与 `lib/date.ts` 的 `shortDate`，不直接调 `toLocaleString`，也不手拼 ISO 串。
- 带月份名或星期的标题（日历标题、议程的日期、往来邮件分组、侧面板顶行、会议建议卡片）用 `Intl.DateTimeFormat(dateLocale(), …)`，不改成数字写法。
- 日期 / 时间输入一律用 `components/date-input.tsx` 的 `DateInput` / `TimeInput`，值的格式与原生输入框相同（`YYYY-MM-DD`、`HH:mm`）。桌面端是按界面语言显示、可以直接打字的输入框（原生输入框跟 WebView 的语言走，不跟设置里选的语言走）；手机端（`isNative()`）仍是原生输入框，用系统的日期 / 时间选择器。
- 输入的文字读不出日期时字段保持原值并标红：保存函数开头调 `blockOnInvalidField()`，为真就返回，否则会按旧值存下去。弹窗（Radix Dialog）里用到时给 `DialogContent` 挂 `onEscapeKeyDown={keepDialogOnEscape}`，Esc 才是撤销输入而不是关弹窗。

## 日历 / 待办 / 通讯录 / 文件

- 待办模块（`components/todo/`，桌面导航在日历上面，Ctrl+7）：任务存在日历里（Task），左侧清单栏即日历（全部 / 旗标邮件 / 各账号的清单，新建改名删除与日历模块同一个对象，对话框共用 `calendar/calendar-dialog.tsx`）。右侧可切 列表（已过期 / 今天 / 之后 / 没有日期，已完成折叠）与 看板（按 JSCalendar `progress` 分 待处理 / 进行中 / 已完成三列，拖动经 `SetTaskProgress` 写回服务器；failed 归待处理、cancelled 归已完成），选择存 localStorage `czlmail.todo.layout`；编辑栏的「状态」随 `TaskInput.progress` 保存（空时按 completed 推），否则保存一次「进行中」就变回待处理；改清单经 `calendarIds` 整体替换。开了待办旗标时另列旗标邮件（`ListTodoEmails` 读本地缓存、排除回收站与垃圾邮件，`RefreshTodoEmails` 让各账号服务端按 `$flagged` 补查后再读），勾选即 `SetTaskFlag` completed，点开跳邮件模块。
- 月视图按周分行，`layoutWeek` 给全天与跨天日程分配行，画成连续横条；周/日视图顶部全天区复用。
- 日程与任务编辑都是右侧面板；日程里改开始日期 / 时刻时结束跟着移动、时长不变（按日历天数与钟点移，不按毫秒）；参加者没改动时 `attendees` 传 null，否则会清掉参加者的回复状态。
- 通讯录编辑表单在详情栏（`contacts/contact-editor.tsx`），照片前端缩到 256px JPEG data URI。保存联系人以本机缓存的原卡片为底（`rust-core/src/app/contacts_patch.rs`）：编辑器没改的属性不发；改过的列表条目按原 key 写回，只改用户动过的字段，pref / kind / mediaType / countryCode 等编辑器不管的属性保留。单值属性（姓名、组织、职务等）改过时仍按编辑器写法整体重写。
- 联系人的显示名与排序键（`rust-core/src/pim/contact_name.rs`）：卡片的全名（`name.full`）只是姓名组件换了个顺序时（Exchange / 手机导入的「姓 名」「姓, 名」）不算自己起的显示名，按「设置 → 通讯录」的姓名顺序重新组合；与组件不一样的全名原样显示，编辑器的「显示的姓名」读写的就是它，留空即自动。中日韩姓名一律姓在前、不加空格，显示与排序都不随设置（只认汉字、假名、谚文的区间，表情符号不算）。排序键不含称谓与后缀，列表按排序键的首字分组；带变音符的拉丁字母在当前界面语言里是独立字母才自成一组。两项设置只存本机（`contactNameOrder` / `contactSortOrder`），进程内是一份全局的 `NameStyle`，同步落库时按它算。缓存里的显示名按什么算的记在 `contactNamesAs`（规则版本 + 两项设置），启动与改设置时对不上就重算（`Store::recompute_contact_names`：只改显示名、排序键、检索文字三列，只改有变化的行）；改了算法要把 `CONTACT_NAME_RULES` 加一。写回服务器的 `name.full` 在自动时固定按「名 姓」组合，不随本机设置。
- 联系人列表头像即选择按钮（Shift 连选）；详情分「资料」（含近期日程）与「往来邮件」两个标签：`EmailsWith` 按联系人全部邮箱 + 方向分页，与 `ListUnified` 一样每页先让各账号服务端补齐 [offset, offset+limit)，界面必须从第一页依次翻；总数取各账号服务端合计，有账号失败时退回本地数。
- 联系人详情底部的「更多信息」（默认收起，卡片上有才出现）只读地列出编辑器不管的属性：`rust-core/src/app/contacts_extra.rs` 从原卡片里取出（`ContactForm.extras`，保存时不看），包括别的属性（日历地址、密钥、称呼方式、各语言的写法、vCard 专有属性、服务器自己的属性）与编辑器只取一个的属性里剩下的（第二个组织、别的昵称 / 备注 / 职位、照片以外的媒体、`name.sortAs`）。属性名在 `lib/contact-names.ts` 的 `extraLabel` 换成人话，不认识的原样显示。不做这些属性的编辑：保存路径只发改过的属性，它们不会丢；给编辑器加了新属性时，把它从 `contacts_extra.rs` 的列表里拿掉。
- 系统拖入文件：`lib/file-drop.ts` 统一分发（运行时只允许一个 OnFileDrop 回调），文件模块在前台时上传，否则 .ics 导入。
- 首次引导（开机自启/默认应用）只弹一次，标记存 localStorage。
