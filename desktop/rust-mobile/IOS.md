# iOS 壳接入 Rust 内核

内核由 Go 换成 Rust 之后, iOS 壳 (私有仓库 `czlmail-mobile`) 调用的 C 函数 **名字、参数、语义都没变**
(`CzlStart` / `CzlCall` / `CzlServe` / `CzlHostReply` / `CzlFree` / `CzlOpenURL` / `CzlNotificationActivated` / `CzlResume`),
宿主请求的 kind 与 JSON 也没变。Swift 代码 (`Core.swift`、`HostHandler.swift`) 不用改, 要改的只有构建与链接。

## 壳要改的地方

1. **`scripts/build-core.sh`**: 不再 `go build -buildmode=c-archive`, 改为 cargo 出静态库 (下面「编译」一节的命令),
   每个切片的 `include/` 里只放 `desktop/rust-mobile/include/czlmail.h`, `module.modulemap` 改成:

   ```
   module CzlCore {
     header "czlmail.h"
     export *
   }
   ```

   `CzlCore.xcframework` 的名字与 `import CzlCore` 不变。原来拷的 `libczl.h` (cgo 生成) 与 `mobile_core.h` 不再有。
2. **`ios/CzlKit/Package.swift`** 的 `linkerSettings`: 保留 `Security` 与 `CoreFoundation` 即可 (实测 `aarch64-apple-ios` 的
   `libczlcore.a` 只带这两个框架就能链接成可执行文件); `resolv` 是 Go 运行时要的, Rust 版不需要, 留着也无害。
3. **钥匙串**: 不用改。Rust 版在 iOS 上照 Go 版直接调 Security 框架 (`src/ios_keychain.rs`): 通用密码、service / account
   与 Go 版相同, 新建条目 `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, 先 Update 再 Add —— Go 版存下的凭据升级后照样读得到。
4. **推送与通知扩展的文案**: `pushInfo` / `pushDecrypt` / `pushSignIns` / `uiLocale` 这四个宿主请求的处理不用改,
   但 Rust 内核目前**还不会发出它们** (见下「内核需要配合」), 新邮件推送与扩展文案在内核补上之前不工作。

## 编译 (局域网 Mac)

工具链钉在 `desktop/rust-toolchain.toml` (1.100.1)。首次在 Mac 上:

```bash
cd ~/code/czlmail/desktop
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
```

出三个切片并合成 xcframework (在 `czlmail-mobile/scripts/build-core.sh` 里替换 `build()` 那一段):

```bash
core="${CZL_CORE:-$here/../czlmail}/desktop"
version="$(git -C "$core" describe --tags --match 'v*' --abbrev=0 2>/dev/null || echo dev)"
export IPHONEOS_DEPLOYMENT_TARGET=16.0
for t in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios; do
  (cd "$core" && CZLMAIL_VERSION="$version" cargo build -p czlmail-mobile --lib --release --target "$t")
done
lib=libczlcore.a
mkdir -p "$work/device" "$work/sim"
cp "$core/target/aarch64-apple-ios/release/$lib" "$work/device/libczl.a"
lipo -create "$core/target/aarch64-apple-ios-sim/release/$lib" \
             "$core/target/x86_64-apple-ios/release/$lib" -output "$work/sim/libczl.a"
for d in device sim; do
  mkdir -p "$work/$d/include"
  cp "$core/rust-mobile/include/czlmail.h" "$work/$d/include/"
  printf 'module CzlCore {\n  header "czlmail.h"\n  export *\n}\n' > "$work/$d/include/module.modulemap"
done
xcodebuild -create-xcframework \
  -library "$work/device/libczl.a" -headers "$work/device/include" \
  -library "$work/sim/libczl.a" -headers "$work/sim/include" \
  -output "$out"
```

只想确认能编过时: `cargo check -p czlmail-mobile --target aarch64-apple-ios`。

注意:
- `cargo` 出的 `libczlcore.a` 带全部依赖 (含 SQLite、aws-lc), 每个切片几十 MB, 链进 App 后由链接器裁掉没用的部分。
- 远程 (SSH) 编译不碰钥匙串与签名, 只出静态库; 签名、装机仍按 `czlmail-mobile/CLAUDE.md` 交给登录会话。
- Mac 磁盘紧张时编完删掉 `desktop/target/*-apple-ios*`。

## 与 Go 版的对照

| Go (`mobile_core.go`) | Rust (`src/ffi.rs`) | 说明 |
|---|---|---|
| `CzlStart(CzlEventFn, CzlHostFn)` | 同名 | 返回时启动完成 (读配置、开库), 会话在后台恢复 |
| `CzlSetenv(char*, char*)` | 同名 | iOS 不用 |
| `CzlCall(char*, char*, int*) -> char*` | 同名 | 结果 / 错误文本 malloc 分配; 错误是 `<码> <英文>` |
| `CzlFree(void*)` | 同名 | 即 `free` |
| `CzlHostReply(int64_t, char*)` | 同名 | 答复 `{"result":…}` / `{"error":…}` |
| `CzlResume()` | 同名 | 见「内核需要配合」: 目前只记日志 |
| `CzlOpenURL(char*)` | 同名 | 交给内核 `handle_args` 排进打开请求队列 |
| `CzlNotificationActivated(char*)` | 同名 | 交给内核 `notify::activated` |
| `CzlServe(...)` | 同名 | 请求体忽略 (本地路径都是 GET) |

宿主请求 (内核 → 壳) 照旧: `pickFiles` / `openURL` / `notify` / `badge` / `openPath` / `authSession` / `authSessionClose`
已接上; `scheduleReminders` / `pushInfo` / `pushDecrypt` / `pushSignIns` / `uiLocale` 等内核接口公开后再接。

## 内核需要配合

这些能力在内核里是 crate 内可见的 trait / 方法, `czlmail-mobile` 实现不了, 要内核公开:

- 回到前台: 一个公开的 `App::resume()` (Go `CzlResume`: `wakePush` + `wakeNotes(true)` + `planRemindersSoon(true)`)。
- 日程提醒交给系统: `ReminderHost` (宿主请求 `scheduleReminders`) 公开并有登记入口; 提醒轮询 `start_reminders` 也要有人启动。
- 推送: `PushNative` (宿主请求 `pushInfo` / `pushDecrypt` / `pushSignIns`) 公开并有登记入口。
- 通知扩展的文案: `HostHooks::ui_locale` 公开, 或单独的登记入口, 让壳收到 `uiLocale` (Go `reportUILocale`)。
