# 界面冒烟测试

发版前用: 起一台假 JMAP 服务器与一个开发实例的桌面端 (Rust + Tauri), 经 CDP 像用户一样把主要界面走一遍,
每一步同时核对界面与服务器上的结果。单元测试只测内核, 这里测的是界面实际怎么调后端: 返回的 JSON 形状、事件、
本地路径 (`/czl-blob`、`/czl-remote`)、拖放、窗口按钮。

目前只在 Windows 上跑 (WebView2 的远程调试端口经环境变量打开; 窗口状态用 Win32 查)。

## 准备

```
cd desktop
cargo build -p czlmail                                                      # 桌面端 (前端先 pnpm build, 产物嵌进 exe)
cargo build -p czlmail-core --features test-support --example fake_server  # 假服务器
cd scripts/ui-smoke && npm install                                          # playwright-core (只用它的 CDP 客户端, 不下载浏览器)
```

## 运行

```
node smoke.mjs
```

逐步打印 `PASS` / `FAIL`, 失败时截图与结果在 `out/` (`results.json`、`fail-<步骤>.png`、`app.log`、`shapes.txt`)。

参数:

| 参数 | 默认 | 说明 |
|---|---|---|
| `--instance=<名字>` | `uismoke` | 开发实例名 (`CZLMAIL_INSTANCE`): 数据目录 `%APPDATA%\czlmail-<名字>`, 钥匙串服务名 `czlmail-<名字>` |
| `--port=<端口>` | `9339` | WebView2 的远程调试端口 |
| `--only=a,b` | 全部 | 只跑这几步 (登录的两步总会跑) |
| `--keep` | | 结束时不删实例数据, 便于事后查看 |
| `--exe=` / `--server=` / `--out=` | | 桌面端、假服务器、输出目录的路径 |

## 做了什么

- **假服务器** (`desktop/rust-core/examples/fake_server.rs`): `czlmail_core::jmaptest` 加上预置数据 ——
  个人账号 `a1` (HTML / 纯文本 / 附件 / cid 内嵌图 / 远程图 / 会话 / 日历邀请 / 退订头 / 验证码 / 中文邮件与几十封填充邮件,
  自建文件夹, 日历与重复事件、任务, 通讯录, 网盘文件, 带签名的发件身份)、共享账号 `a2`,
  另有第二个用户 `second@example.test` (账号 `b1`) 用来测附加登录。地址都是保留域名, 不会连到外部。
  第一行输出是连接信息的 JSON。
- **桌面端**: 以开发实例启动 (与正式版互不影响), 环境变量
  `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=<端口>` 打开 WebView2 的调试端口, 代码里不需要开关。
  假服务器是 `http://127.0.0.1`, 登录本来就允许本机地址用 http, 不需要绕过。
- **假 AI 服务** (`fake-ai.mjs`): Responses API 的流式接口, 翻译按编号回 `[EN] 原文`, 其它回一句固定总结。
- **步骤**: 登录 → HTML 正文与 iframe 隔离 → cid 图 → 远程图拦截与放行 → 附件预览与 `/czl-blob` 响应头 → 验证码标签 →
  邀请横幅 → 星标 / 未读 / 归档撤销 / 删除撤销 / 移动 / 拖到文件夹 (逐个核对服务器) → 服务器推送新邮件 → 搜索 →
  统一视图的未读 → 写信 (收件人补全、草稿、拖入附件、发送、草稿删掉) → 回复 (In-Reply-To) → 日历 (重复事件、新建) →
  待办 (新建、完成、看板拖动) → 日期输入框 (输入、月历、读不出时拦下保存) → 通讯录 (改照片、新建) → 文件 (上传、重命名) → 笔记 (启用、新建、同步) →
  设置各分区 (打开无报错、自动回复、过滤规则、切换语言) → MCP (开关、调用工具、带 Origin 被拒) →
  AI (配置、翻译、总结) → 附加登录 (添加、读信、用它回信) → 返回 JSON 与 models.ts 比对 → 窗口按钮 (最大化 / 还原 /
  最小化、单实例唤出、关闭只隐藏) → 退出登录。
- **形状比对** (`shapes.mjs`): 调界面读数据用的六十多个方法, 与 `frontend/wailsjs/go/models.ts` 逐字段比对;
  缺字段、多字段、标量类型不对算失败。数组 / 对象为 null 不算失败 (旧版对空列表也返回 null), 只记进 `out/shapes.txt`。

## 注意

- 只结束自己启动的进程 (按 PID)。结束时用 `czlmail purge` 删掉开发实例的数据目录, 另删 WebView 数据目录
  (`%APPDATA%\czlmail-<实例>.exe`, purge 不删它)。purge 对开发实例不碰钥匙串, 由
  `cleanup-keychain.ps1` 删掉 `czlmail-<实例>:` 开头的条目 (AI Key、中途失败没退出登录时的密码), 不碰正式版的 `czlmail:`。
- 不点「打开」附件 / 网盘文件: 那会用系统程序打开 (记事本等), 下载路径由 `files` 一步的上传与 `attachments` 的预览覆盖。
- 跑的时候会弹系统通知 (新邮件、日程), 标题是「CZL Mail (uismoke)」。
- 远程图片放行后会经 `/czl-remote` 去取 `images.invalid` (取不到, 回 502): 只核对请求发出, 不核对图片显示。
