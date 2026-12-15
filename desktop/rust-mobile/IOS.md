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
4. **推送、提醒与通知扩展的文案**: `scheduleReminders` / `pushInfo` / `pushDecrypt` / `pushSignIns` / `uiLocale`
   的处理不用改, 内核发出的载荷与 Go 版相同 (内核 `rust-core/src/app/mobile.rs` 有逐项的表与单元测试)。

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
  (cd "$core" && CZLMAIL_VERSION="$version" cargo build -p czlmail-mobile --lib --profile release-mobile --target "$t")
done
lib=libczlcore.a
mkdir -p "$work/device" "$work/sim"
cp "$core/target/aarch64-apple-ios/release-mobile/$lib" "$work/device/libczl.a"
lipo -create "$core/target/aarch64-apple-ios-sim/release-mobile/$lib" \
             "$core/target/x86_64-apple-ios/release-mobile/$lib" -output "$work/sim/libczl.a"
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
- `release-mobile` 是 `desktop/Cargo.toml` 里偏体积的配置 (opt-level s + 完整 LTO, panic 仍是 unwind: FFI 入口靠 `catch_unwind`), Android 的 `build-core.sh` 用同一个。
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
| `CzlResume()` | 同名 | 内核 `App::resume`: 续期推送、笔记立刻同步、重新登记提醒 |
| `CzlOpenURL(char*)` | 同名 | 交给内核 `handle_args` 排进打开请求队列 |
| `CzlNotificationActivated(char*)` | 同名 | 交给内核 `notify::activated` |
| `CzlServe(...)` | 同名 | 请求体忽略 (本地路径都是 GET) |

宿主请求 (内核 → 壳) 照旧: `pickFiles` / `openURL` / `notify` / `badge` / `openPath` / `authSession` / `authSessionClose`
由本 crate 的 `host.rs` 发出; `scheduleReminders` / `pushInfo` / `pushDecrypt` / `pushSignIns` / `uiLocale`
(Android 另有 `installPackage`) 由内核经 `App::attach_mobile` 交来的通道 (`host::NativeRequests`) 发出。
原生壳答复的错误 `<码> <英文>` 原样到界面 (文件选择 2267、Android 选文件夹 2270 等), 内核自己的读不懂 / 找不到保存目录为 2263 / 2264。
