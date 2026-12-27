# 桌面壳、通知、启动与日志

路径相对 `desktop/`，`core/` = `rust-core/src/`，`shell/` = `src-tauri/src/`。

## 窗口与托盘

- Windows 与 macOS 上关闭窗口只隐藏（`shell/window.rs` 的 `HIDE_ON_CLOSE`，`lib.rs` 的 `on_window_event` 里 `prevent_close` + `hide`），常驻托盘继续收信；托盘左键恢复、右键菜单退出（`shell/tray.rs`）。Linux 暂无托盘，关窗即退出。
- 窗口没有独立的系统标题栏（`shell/window.rs`、`components/window-controls.tsx`）：各栏顶行挂 `titlebar` 类（空白处拖动、双击最大化，其中的按钮输入框照常点），左侧模块栏整条可拖；邮件阅读栏未选中邮件时也保留顶部拖动区。拖动靠 CSS 变量 `--wails-draggable: drag`：`boot.js` 在这类区域按下左键后真的移动了才调 `startDrag`（一按下就拖会与界面自己的双击最大化撞在一起）。
- Windows 无边框（`decorations(false).shadow(true)`，保留系统阴影与圆角，贴边调整大小由 Tauri 处理），最小化 / 最大化 / 关闭画在右上角；关闭经 `CloseWindow` 调 `window.close()`，与系统按钮同走 `CloseRequested`；贴着窗口右缘的顶行按实际位置打 `data-caption-end` 让出按钮宽度，不靠各模块登记。
- macOS 保留红绿灯（`TitleBarStyle::Overlay` + 隐藏标题），`window.rs` 的 `TRAFFIC_LIGHTS` 把它移到 48px 顶行的中线（`y` 不是中线，取值沿用 CZL AI 桌面端的实测），模块栏在 macOS 上加宽到 68px、按钮从 48px 以下开始，没有模块栏的独立窗口由顶行让出左侧 72px；全屏时 `window-controls.tsx` 给 `<html>` 挂 `fullscreen`，让位取消；**不要改用带 NSToolbar 的标题栏样式**：工具栏会截走窗口顶部 38px 的点击，顶行按钮点不动。Linux 用系统标题栏。
- 左上角的 Logo：Windows 桌面端保留；macOS 桌面端不放 Logo 也不放工具按钮，模块按钮排在红绿灯下面，全屏时顶到最上面。用 `<html>` 的 `mac` + `desktop` 类（`app/layout.tsx`，`desktop` 只有桌面壳才有）区分，平板与浏览器照旧显示 Logo。
- Linux 桌面版（x86_64）随发版出 AppImage、deb、rpm 三种包（`release.yml` 的 `linux` 任务，在 ubuntu-22.04 上编，要 webkit2gtk-4.1）。没有托盘、开机自启与默认邮件程序登记（`platform/integration_other.rs`），关窗即退出；数据目录 `~/.config/czlmail`，凭据经 Secret Service（GNOME Keyring / KWallet）。在线更新只对 AppImage 生效（原地替换 `APPIMAGE` 指向的文件），deb / rpm 打开下载页（2156）。WebKitGTK 把 iframe 的导航也交给导航回调，见 `security.md`。
- 独立窗口（`shell/window.rs` 的 `open_popout`，界面 `lib/popout.ts`、`components/popout-window.tsx`）：邮件或草稿单独开一个 `popout-*` 窗口，入口是双击列表行、阅读工具条、右键菜单与写信面板的「在新窗口中打开」，只有桌面壳有。
  - 界面方法 `OpenWindow(kind, accountId, emailId, title)` 由壳处理（同 `CloseWindow`，内核里是空操作）；窗口加载同一个页面、同一个数据目录，地址带 `?popout=message|draft&account=&id=&label=`，与主窗口共用 `app_webview()` 的设置，`capabilities/main.json` 按 `popout-*` 放行订阅事件。同一封邮件 / 草稿再打开时置前已有窗口（标签由账号与 id 拼出），空白新邮件每次新开。
  - 关闭：系统的关闭（Alt+F4、任务栏）先以 `window:close-requested` 事件交给页面，写信窗口存好草稿后自己调 `CloseWindow`（弹出窗口里直接销毁）；页面没响应时 5 秒内再关一次直接关。界面自绘的关闭按钮先派发可取消的 `czlmail:window-close`。
  - 阅读窗口与写信窗口各记一份位置与大小（`popout-message-window.json` / `popout-draft-window.json`，格式同 `window.json`），已开着几个时依次错开。只有主页面向看门狗报到；文件对话框挂在有焦点的弹出窗口上。
  - 弹出窗口里的改动经 BroadcastChannel `czlmail.windows` 通知主窗口重载列表；写信面板挪到新窗口时，回复 / 转发的原邮件与 References 经 localStorage 交接（存下来的草稿只有 In-Reply-To）。
  - 开在写信窗口里的草稿（`lib/draft-windows.ts`）：写信窗口打开时、每次存草稿后（带上这封草稿用过的全部 id，存草稿是建新删旧）、主窗口启动时问起时经 `czlmail.windows` 报告自己的标签与草稿，关闭时报告关闭。主窗口里单击、双击这封草稿，或回复一封其未发送的回复正开在窗口里的邮件时，用界面方法 `FocusWindow(label)`（壳处理，内核里是空操作，窗口已不在时返回 false）把那个窗口置前，不在写信面板里再开一份。 主窗口写信面板里的草稿也用标签 `main` 登记（主窗口自己不记这一条），阅读窗口里点回复时据此置前主窗口，`FocusWindow` 认这个标签。把草稿装进写信界面的入口有四处（主窗口的列表点选与回复、阅读窗口的回复、写信窗口按 id 打开），**新增入口时要先查登记**。
- 设置与 AI 助手没有顶行：Windows 上内容区上方留 40px 拖动区给窗口按钮（只在 `html.win`）。
- 从托盘恢复（`window::show`）：窗口最小化时才 `unminimize`（无条件还原会把最大化的窗口变回普通大小），再 `show`，抢前台走 `rust-platform-ffi/src/window.rs` 的 `raise_to_foreground`（AttachThreadInput 挂到当前前台线程后 SetForegroundWindow）。**不要用「置顶再取消」那套**：取消那一步没落地窗口就会一直压在所有程序上面。
- 托盘用 Tauri 的 `TrayIconBuilder`。Windows 托盘图标是多帧 ico（16 / 20 符号、24 / 32 完整标志），按主显示器缩放挑帧，不交给解码器（它总取最大一帧，100% 缩放下会糊）。macOS 菜单栏是模板图 `build/tray/menubar@2x.png`，点击出菜单（打开/退出），未读数显示在图标右侧与 Dock 角标；窗口隐藏后点 Dock 图标经 `RunEvent::Reopen` 找回。
- 单实例用 `tauri-plugin-single-instance`（`shell/instance.rs`，必须最先注册）：标识取 `paths::instance_id()`，再次启动时把参数（相对路径先按那个进程的工作目录拼成绝对路径）转给已有实例并唤出窗口。开机自启带 `--background`：只有关窗能缩到托盘的平台才据此隐藏启动。
- 窗口大小 / 最大化（Windows 另有位置，GetWindowPlacement 的 rcNormalPosition）存数据目录 `window.json`（`core/window_state.rs` + `shell/window_state.rs`），每 5 秒比对、变了才写，退出前再存一次；窗口第一次真正显示前不保存（页面加载完才显示并最大化，之前存会冲掉上次的最大化）。栏宽按像素存 localStorage `czlmail.panes.<模块>`，只记用户拖动。
- 系统拖入文件：Tauri 自己的拖放处理在 Windows 上会换掉 WebView2 的拖放目标，界面里的 HTML5 拖动全部失灵，所以关掉（`disable_drag_drop_handler`）；`boot.js` 在页面里接住拖入的文件，经 `czl_drop_file` 写到缓存目录 `dropped/<批次>/`（`shell/drop.rs`）再交给 `OnFileDrop`。
- 把附件拖出窗口（只有 Windows）：在阅读栏或列表行的附件块上按下拖动时，界面取消 HTML5 拖动，改调 `DragAttachment(accountId, emailId, blobId)`（壳处理）：先让内核把附件落地到附件目录（与「打开」同一路径同一文件名，路径不由界面给，别的邮件的 blob 拿不到），再在界面线程上用资源管理器自己的数据对象开始系统拖动（`shell/drag_out.rs` → `rust-platform-ffi/src/drag.rs`：IShellItem → IDataObject，`SHDoDragDrop`，只许复制）。从开始拖到文件就绪一直盯着鼠标主按键（`drag_out.rs` 的 `Hold`，每 15 毫秒查一次；取邮件详情那段由界面的 `trackPress` 跟踪），中途松开过就不开始拖动、只提示再拖一次——只看就绪那一刻的话，用户正按着鼠标做别的事会凭空拖起文件。列表行只知道附件名，先读邮件（需要时取正文）按名称与顺序找到附件。

## 系统集成

- Windows 的协议（mailto / webcal / czlmail）与文件关联（.ics / .eml）由程序启动时自己写 HKCU（`core/platform/integration_windows.rs`），只进「打开方式」不抢默认。**不要**用 tauri.conf.json 的 fileAssociations / deep-link 插件：NSIS 安装器会跟着改注册表。
- macOS（`core/platform/integration_darwin.rs`、`launch_agent.rs`）：开机自启写 `~/Library/LaunchAgents/<instanceID>.plist`（直接指向包内可执行文件 + `--background`），程序在 App Translocation 随机路径下运行时拒绝开启；默认应用用 LaunchServices（`rust-platform-ffi/src/launch_services.rs`，不弹确认），所以「设为默认」一步完成，界面按 `IntegrationStatus.platform` 区分文案。协议与 .ics / .eml 声明在 `src-tauri/Info.plist`（打包时并入，bundle id `net.czl.mail`）。macOS 不经命令行传链接与文件，走 `RunEvent::Opened` 交给内核 `handle_args`。附件/网盘文件在 macOS 上不落 .app 包内，一律用 UserCacheDir。
- macOS 签名与公证在 CI（`.github/workflows/release.yml`）：证书导入临时钥匙串，hardened runtime 由内向外签 .app（entitlements 为 `src-tauri/entitlements.plist`，刻意留空，**不开 App Sandbox**），打 DMG 签名后 `notarytool submit --wait`，票据钉到 DMG 与 .app，在线更新的 zip 用钉过票据的 .app 打。secrets：`CZL_MACOS_CERT_P12_BASE64` / `CZL_MACOS_CERT_PASSWORD`、`CZL_APPLE_API_KEY_P8_BASE64` / `CZL_APPLE_API_KEY_ID` / `CZL_APPLE_API_ISSUER_ID`、`CZL_APPLE_TEAM_ID`；任一缺失时退回 ad-hoc 签名（Apple Silicon 不运行无签名代码，用户首次打开需右键放行）。本机 Windows 编不到 macOS 专用代码，只能靠 CI 与 Mac 验证。
- 安装器（`src-tauri/windows/installer.nsi`）按用户安装；安装与卸载前 `CzlStopRunning` 按完整路径结束托盘中的 czlmail.exe（含 `czlmail.exe mcp` 桥）：不能带 `taskkill /T`（在线更新器是安装器的父进程），也不按进程名结束；静默安装（`/S`，在线更新）成功后 `.onInstSuccess` 重新打开程序。旧版装在 `Programs\CZL Mail` 的，安装时迁移附件/网盘文件与开机自启后删除旧目录（`CzlMigrateOldInstall`）。

## 删除本机数据

`czlmail purge [--wait-pid N]`（`core/purge.rs`，由壳 `lib.rs` 的 `run` 在建窗口前分流）：等主程序退出后删钥匙串凭据（按配置推出条目名，每个登录各一份）、AI 密钥、开机自启、协议登记、数据目录、UserCacheDir 下的目录、安装目录的 attachments/files。

- 设置里「删除所有数据」（`DeleteAllData`，`core/app/purge_api.rs`）启动它后退出；卸载程序的可选「删除应用数据」（默认不勾）在删文件前 `ExecWait czlmail.exe purge`，覆盖升级时不执行。卸载（非升级）时安装器另删 WebView 数据目录 `%APPDATA%\czlmail.exe`（purge 不删它）。
- 开发实例只删自己的目录与自己的通知登记，不碰钥匙串与其余注册表。
- 通知登记（`notify::unregister`）：`HKCU\Software\Classes\AppUserModelId\<实例 ID>` 与唤起类 ID 的 `CLSID\<guid>`。
- `remove_dir_all` 在部分 AppData 目录上会失败，去掉只读属性后由深到浅逐个删除兜底（`core/purge/remove.rs`），每个目录最多重试 10 次（WebView 进程退出较慢）。

## 通知

- 新邮件通知只针对收件箱（kind=inbox）里新建的邮件；发件人是自己的地址时不通知。自己的地址（`core/app/own_addresses.rs`）= 所有登录的登录名 + 所有账号的发件身份（10 分钟缓存，有账号的身份没取到时只缓存 1 分钟；锁外并行取、每个 5 秒超时，取不到的账号沿用上次的身份，过期后先返回旧结果再后台刷新；登录 / 账号增减时 `forget_own_addresses` 标记过期，主登录换人 `reset_own_addresses` 连旧结果一起丢），`OwnAddresses` 给阅读栏的「我」与写信时去掉自己。通知 actionID 是 `<本机账号id>/<邮件id>`，附加登录的账号 id 带前缀。
- Windows（`core/notify/windows.rs`）：不登记 AppUserModelID 的话 toast 静默地什么都不显示。启动时自己写 `AppUserModelId\<ID>` 的 DisplayName / IconUri（`build/appicon.png` 存成数据目录的 `notification-icon.png`），并清掉旧版留下的 `CustomActivator` 与唤起类 ID。toast 经 WinRT 发，点击在进程内回传 ActionID：程序在运行时点通知能跳转，程序退出后从操作中心点旧通知不会拉起程序。测试实例用自己的 AppUserModelID（`net.czl.mail.<实例>`）与派生的类 ID，显示「CZL Mail (<实例>)」，与正式版互不抢点击。
- macOS / iOS / Android 的原生通知由宿主发（`notify::set_poster` 登记，点开时宿主调 `notify::activated`）。macOS 由壳登记（`src-tauri/src/notification.rs` → `rust-platform-ffi/src/user_notifications.rs`，UNUserNotificationCenter，通知标识即 ActionID，汇总通知用 `#czlmail-` 开头的序号标识、点开时还原成空）；不是从 .app 包运行时不登记，退回 osascript（挂在「脚本编辑器」名下，点击回不到本应用）。
- 按账号静音存 `mutedMailAccounts`（设置 → 通知 → 按邮箱设置），邮件照常同步只是不弹通知；静音账号的未读不计入托盘、导航与侧栏汇总的红色角标，它自己的收件箱用灰底角标（`UnreadBadge quiet`，保存设置发 `settings:changed`）。
- iOS 新邮件推送（`core/app/push_relay.rs`，`push_enabled` 只在 iOS 为真，桌面能跑单测）：程序挂起后 EventSource 断开，改由服务器推。
  - JMAP PushSubscription + 新邮件推送扩展（draft-ietf-jmap-emailpush，账号级能力 `urn:ietf:params:jmap:emailpush`），推送地址来自 CZL Connect 推送中转（`connect.czl.net/api/push`），内容按 RFC 8291 用设备公钥加密，中转只转密文；原生壳管设备令牌、密钥与解密（宿主请求 `pushInfo` / `pushDecrypt`，见 `core/app/mobile.rs` 的宿主请求表），通知扩展解密后显示发件人与主题。
  - 订阅只推开了通知、没静音账号的收件箱，排除自己任一地址；新建后从中转取 PushVerification 完成验证再启用。
  - **每个登录各一份**中转登记与 PushSubscription（设备密钥共用）；`pushRelay` 设置是 `{"signIns":{"<前缀>":登记}}`（旧版的单份登记读作主登录的）；退出 / 移除登录 `stop_push(前缀)` 只撤它自己的，主登录换人 `forget_push` 只删主登录那份。
  - 推送载荷里只有密文与服务器账号 id，认登录靠 auth：主登录用设备 auth，附加登录用 `HMAC-SHA256(设备 auth, "czlmail push auth "+前缀)` 前 16 字节（`push_auth_for`，与 `czlmail-mobile` 的 `PushKeys.forSignIn` 一致，不能改）；内核经宿主请求 `pushSignIns` 告知有推送的附加登录，通知扩展逐个试 auth，用解开的那个登录拼出带前缀的本机账号 id 作为 actionId；`pushDecrypt` 带 `signIn` 选 auth。
  - Stalwart 订阅 7 天过期：每 12 小时与回到前台（`CzlResume`）续期。推送生效后同步不再弹新邮件通知（`push_covers`），覆盖的账号存在 `pushRelay` 设置里，启动时先恢复（`prime_push`），冷启动后的第一轮同步不重复弹。

## 启动与日志

- 启动先读配置再开缓存库（`App::startup`），`GetSessionStatus` 等启动就绪（`wait_ready`）：库慢或打不开时不能把已登录用户显示成登录页。
- 会话在后台恢复（几秒）；恢复正在进行时需要会话的调用由 `route` 等它连上（最多 20 秒），否则刚启动就点通知 / 操作会报 2002 未登录；离线退避的间隙里不等。
- 库的 schema 比程序新（装回旧版）时照常打开：迁移（`rust-core/migrations/*.sql`）只允许加表加列，保持向后兼容。
- 启动各阶段记距进程启动的耗时（`startup done` / `dom ready`），白屏时据此区分程序慢还是系统慢。
- 窗口里出现错误页**多半不是进程崩溃**：主页面被导航走时没有崩溃事件，只有一次导航完成。主页面看门狗（`shell/watchdog.rs`）：前端挂载时 `ReportPageLoad` 报到，每次导航完成（`window.rs` 的 `on_page_load`）后 15 秒内前后没有报到就重载回首页；一分钟冷却，一分钟内再出问题留在原处。主窗口的 `on_navigation` 只放行应用自己的源，其它导航一律拦下。
- 日志写 `%APPDATA%\czlmail\czlmail.log`（>5MB 轮转为 .old，`shell/logging.rs`），壳自己的日志（tauri / wry / tao）只记 warn 以上；OAuth 每一步都有记录，不记凭据与邮件内容。文件必须先于 stderr 写且忽略 stderr 的错误：GUI 程序（开机自启/托盘）没有 stderr，写它失败后若中断，日志就一行都进不了文件。
