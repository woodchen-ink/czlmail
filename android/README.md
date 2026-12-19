# CZL Mail Android

Capacitor 壳。界面是 `desktop/frontend` 的静态导出，内核是 `desktop/rust-core` 的 Rust 内核，经 `desktop/rust-mobile`（JNI 入口）编成 `libczlcore.so`，与桌面端共用一份代码。

## 构建

依赖：Rust（版本见 `desktop/rust-toolchain.toml`）与 `cargo-ndk`（`cargo install cargo-ndk`）、JDK 21、Android SDK（compileSdk 36）与 NDK、Node 22、pnpm。

```bash
pnpm --dir ../desktop/frontend install
npm install
npm run build:web      # 界面
npm run build:core     # Rust 内核 → native/app/src/main/jniLibs/{arm64-v8a,x86_64}/libczlcore.so
npx cap sync android   # 把 out/ 复制进工程
cd native && ./gradlew assembleDebug
```

改了内核只需重跑 `build:core` 与 gradle（`PROFILE=debug` 出调试构建，编得快）；改了界面重跑 `build:web` 与 `cap sync`。
调试用模拟器时只编 x86_64 更快：`bash scripts/build-core.sh x86_64`。

发版包由 CI（`.github/workflows/release.yml` 的 `android` 任务）随 `v*` tag 构建，签名密钥在仓库 secrets：
`CZL_ANDROID_KEYSTORE_BASE64`（.jks 的 base64）、`CZL_ANDROID_KEYSTORE_PASSWORD`、`CZL_ANDROID_KEY_ALIAS`、`CZL_ANDROID_KEY_PASSWORD`。
本地签名时把同名环境变量（`CZL_ANDROID_KEYSTORE` 为 .jks 路径）设好再 `./gradlew assembleRelease`。
版本号取 git tag（或 `VERSION` 环境变量），`versionCode = X*1000000 + Y*1000 + Z`。

## 结构

```
capacitor.config.json   appId net.czl.mail, webDir 指向 ../desktop/frontend/out, 原生工程在 native/
scripts/build-core.sh   Rust 内核 (cargo ndk) → jniLibs
native/app/src/main/java/net/czl/mail/
  MainActivity          启动内核、注册插件、接管 /czl-* 与返回键、转交链接与通知点击
  core/Core             内核包装: 环境变量、启动、调用排队
  core/Native           JNI 声明 (实现在 desktop/rust-mobile/src/jni_glue.rs)
  core/CzlCorePlugin    页面 ↔ 内核的 Capacitor 插件 (页面侧是 desktop/frontend/lib/native-bridge.ts)
  core/HostHandler      内核发来的宿主请求: 文件选择、打开文件/链接、通知、凭据、保存目录、安装更新
  core/SecretStore      凭据加密存储 (Android Keystore AES-GCM)
  core/LocalWebViewClient  同源 /czl-* 请求交给内核的本地路径处理器
  core/SyncService      后台同步前台服务; core/BootReceiver 开机与更新后拉起
  core/Notifications    通知渠道与通知
  core/Reminders        日程提醒的系统闹钟 (整表替换、重启后恢复); core/ReminderReceiver 到点弹通知
  core/SystemSync       同步到系统日历 / 通讯录: 权限、系统账号、后台线程; core/SystemCalendars、SystemContacts 写入与对账
  core/SystemAccountService  登记本程序的系统账号类型; core/SystemSyncService 声明账号下有日历 / 联系人数据且只读
```

内核侧的安卓专属代码在 `desktop/rust-mobile`：`jni_glue.rs`（JNI 入口与回调）、`secrets.rs`（凭据经宿主请求交给 `SecretStore`）、`host.rs`（文件选择、保存目录、通知、OAuth 回跳）、`bridge.rs`（宿主请求的通道）；与 iOS 共用 `kernel.rs`、`host.rs`。
日程提醒登记（`scheduleReminders`）、安装更新（`installPackage`）与同步到系统日历 / 通讯录（`systemSyncPermission`、`syncSystemCalendars`、`syncSystemContacts`）的载荷由内核自己组织（`desktop/rust-core/src/app/mobile.rs`、`system_sync.rs`），经同一个通道发出。

## 平台差异与约束

- **调用链**：界面照常调 `wailsjs/go/main/App`，`native-bridge.ts` 转成插件 `call`，Java 在后台线程调 JNI → 内核 `App::call` 按方法名分发。
  内核的事件经 JNI 回调到插件 `notifyListeners`。字符串一律以 UTF-8 `byte[]` 过 JNI：`NewStringUTF` 的 modified UTF-8 处理不了 emoji
- **环境变量**：`HOME`（配置、缓存库、日志落在 `files/.config/czlmail`）、`XDG_CACHE_HOME`/`TMPDIR`（缓存目录）、`TZ`（Android 没有 `/etc/localtime`）在 `start` 之前由 `Native.setenv` 设进进程环境
- **TLS 证书校验**：内核的 HTTPS 请求由系统的信任管理器校验证书（系统证书库加用户自己装的 CA），经 `rustls-platform-verifier` 调它随 APK 带的 Java 组件
  `org.rustls:rustls-platform-verifier`。两处缺一不可：`Native.start(Context)` 在启动内核前把 `Context` 交给校验器（`jni_glue.rs` 的 `init_tls`），
  `app/build.gradle` 按 `desktop/Cargo.lock` 里的版本引入该组件（上游只发布在它自己的 Maven 仓库）。**没初始化时第一次 TLS 握手就 panic**，表现为填完服务器地址就出错
- **panic**：JNI 入口里内核的 panic 截成报错（调用返回 `2996 <方法>: panic`，本地路径答 500），不变成 Java 异常让程序退出；panic 的内容与位置在 `czlmail.log`
- **SQLite**：rusqlite 的 bundled（随内核编进来，带 FTS5），与桌面端相同。包里带 x86_64 供模拟器用
- **本地路径**：页面源是 `https://localhost`，`/czl-*` 与页面同源，由 `LocalWebViewClient` 拦截，`localUrl()` 在安卓返回相对路径（iOS 才需要 `czl-local://`）
- **凭据**：Android Keystore 里生成不可导出的 AES 密钥，密文存私有 SharedPreferences；没有明文回落。程序关闭备份（密钥不随备份迁移，恢复后的密文解不开）
- **后台收信**：Stalwart 只有 EventSource 推送，没有能直达手机的通道。`SyncService`（`specialUse` 前台服务）让进程与长连接常驻，
  常驻通知走最低重要性的「后台同步」渠道，用户可单独关掉而不影响「新邮件与提醒」。系统省电策略严格的机型仍可能断开，需用户把程序设为不受电池优化限制
- **通知**：Android 13+ 启动时请求通知权限；点击通知带 ActionID 回到 `MainActivity` 交给内核（与桌面端同一套 `email:`/`event:`/`update:` 分派）。启动器角标由系统按通知数决定
- **日程提醒**：内核把未来 30 天里最近的 60 条提醒经宿主请求 `scheduleReminders` 整表交来，`Reminders` 逐条设成 AlarmManager 闹钟，
  到点由 `ReminderReceiver` 弹通知，进程被系统回收后照样会响。槽位号即 PendingIntent 的 requestCode，替换时覆盖前几个、取消其余；列表另存 SharedPreferences，
  重启与程序更新会清掉闹钟，`BootReceiver` 按存下的列表重新登记。准点靠 `USE_EXACT_ALARM`（13+，安装即有；Google Play 只允许日历 / 闹钟类程序声明）与
  `SCHEDULE_EXACT_ALARM`（12），拿不到时退回非精确闹钟。内核在会话连上、日历同步、保存设置、退出登录、回到前台（`MainActivity.onResume` → `CzlResume`）时重新登记，
  登记成功后它自己的 30 秒轮询不再弹。用户在系统设置里「强行停止」后闹钟全部失效，下次打开才恢复
- **系统日历 / 通讯录**：设置里两个开关（默认关），打开时才请求日历或通讯录权限。数据挂在本程序自己的系统账号下（账号类型 `net.czl.mail`，
  `SystemAccountService` 登记，不存凭据），日历是只读日历，联系人标为只读；两个开关都关掉时删掉账号，系统随之清掉它名下的数据，卸载时同样。
  内核每次交来应有的全部行，`SystemCalendars` / `SystemContacts` 按哈希对账（事件的 `SYNC_DATA1`、联系人的 `SYNC1`），规则与换算见
  `docs/architecture/sync.md`。系统日历不接受的事件（它读不懂的重复规则）跳过不写。日志只记异常类型，不记日程与联系人内容
- **OAuth**：授权页开在系统浏览器，回调仍走内核的回环端口；回环页 302 到 `czlmail://signin`（`MobileBrowser::return_url`）让浏览器把程序带回前台——后台进程自己无法启动界面
- **返回键**：先交给界面 `window.__czlBack()`（`lib/native-back.ts`：关弹窗、详情回列表、收侧栏，登记方是 `useEdgeSwipe` 的返回手势与侧栏抽屉），界面不处理时 `moveTaskToBack` 退到后台，不结束进程
- **文件**：选择文件复制进缓存目录再交给内核（内核读不了 content://）；不支持选择文件夹（导入/导出笔记库、上传文件夹在内核里失败）。
  保存到「下载/CZL Mail」（Android 11+，不需要存储权限）；打开附件经 FileProvider 交给系统程序，没有程序能打开时给分享面板
- **在线更新**：与桌面端同一套 GitHub Releases 检查（`czlmail-android.apk`，SHA256SUMS 校验），下载后交给系统安装器；首次需要用户允许「安装未知应用」。签名密钥一旦更换，已安装的用户无法覆盖升级
- **链接**：清单登记 `czlmail://`（复制邮件链接、OAuth 回跳）与 `mailto:`
- 不提供：MCP、托盘、开机自启设置、默认应用设置、退出、「删除所有数据」（系统设置里清除数据即可）

## 未完成

- 真机验证（目前只在 x86_64 模拟器上跑过）；armeabi-v7a 未验证，不在发版包里
- 写信面板的键盘遮挡、分享到本程序（ACTION_SEND）、`.ics` 文件打开
