# wailsjs: 界面与内核的调用契约

这个目录最初由 Wails 的 `wails generate module` 生成。后端换成 Rust 后不再有生成器, 文件改为**手工维护**, 是界面调用内核的唯一契约。目录名与文件头里的 "DO NOT EDIT" 保持原样, 免得改动所有 import。

| 文件 | 内容 |
|---|---|
| `go/main/App.js` | 每个内核方法一个函数, 转给 `window.go.main.App.<方法名>(...)`, 参数按位置传 |
| `go/main/App.d.ts` | 上面这些函数的签名 |
| `go/models.ts` | 参数与返回值的模型类 (传给方法的对象要 `X.createFrom({...})`) |
| `runtime/` | 事件、窗口、剪贴板等运行时函数, 转给 `window.runtime` |

`window.go` 与 `window.runtime` 由宿主装上:

- 桌面端: `desktop/src-tauri/src/boot.js` 在页面脚本之前注入, 调用经 Tauri 命令进 `czlmail_core::App::call(方法名, 参数)`。
- 移动端: `lib/native-bridge.ts` 的首帧脚本, 经 Capacitor 插件 `CzlCore` 进同一个 `App::call`。

## 加或改一个方法

1. 内核: 在 `desktop/rust-core/src/app/` 里实现, 并接进 `app.rs` 的 `App::call` 分发与 `implemented` 清单 (方法名与这里的函数名一致)。
2. 这里: `App.js` 加转发函数, `App.d.ts` 加签名, 有新的参数或返回结构时在 `models.ts` 加模型类。字段名是 camelCase, 与内核的 serde 输出一致。
3. 跑 `cargo test -p czlmail-core ui_methods_dispatched`: 它读 `go/main/App.d.ts` 的全部 `export function`, 内核没接上的方法会让测试失败。
