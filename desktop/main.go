//go:build !ios && !android

package main

import (
	"context"
	"embed"
	"log"
	"os"
	"slices"

	"github.com/wailsapp/wails/v2"
	"github.com/wailsapp/wails/v2/pkg/logger"
	"github.com/wailsapp/wails/v2/pkg/options"
	"github.com/wailsapp/wails/v2/pkg/options/assetserver"
	"github.com/wailsapp/wails/v2/pkg/options/mac"
	"github.com/wailsapp/wails/v2/pkg/options/windows"
	"github.com/woodchen-ink/czlmail/desktop/internal/config"
	"github.com/woodchen-ink/czlmail/desktop/internal/mcpbridge"
	"github.com/woodchen-ink/czlmail/desktop/internal/platform"
)

// all: 前缀是必须的 —— Next.js 的导出产物里有以下划线开头的目录 (_next),
// 默认的 embed 规则会把它们整个跳过, 导致运行时只剩一个没有样式与脚本的 HTML。
//
//go:embed all:frontend/out
var assets embed.FS

func main() {
	// `czlmail mcp` 作为 MCP stdio 桥运行, 不启动窗口。见 mcp_bridge.go。
	// `czlmail purge` 删除本机全部数据, 供「删除所有数据」与卸载程序调用。见 purge.go。
	if len(os.Args) > 1 && os.Args[1] == purgeArg {
		os.Exit(runPurge(os.Args[2:]))
	}
	if len(os.Args) > 1 && os.Args[1] == "mcp" {
		os.Exit(mcpbridge.Run(version))
	}

	app := NewApp()
	app.frame.reload = app.reloadWindow
	// 开机自启时直接留在托盘。
	startHidden := hideOnClose && slices.Contains(os.Args[1:], platform.BackgroundFlag)

	opts := &options.App{
		Title:     "CZL Mail",
		Width:     1400,
		Height:    900,
		MinWidth:  960,
		MinHeight: 600,
		// Windows 不要系统标题栏, 窗口按钮并进界面顶行 (见 window_frame.go)。
		// 保留系统的阴影与圆角 (DisableFramelessWindowDecorations 为假), 贴边调整大小由 Wails 处理。
		Frameless: framelessWindow,

		AssetServer: &assetserver.Options{
			Assets: assets,
			// 嵌入资源里找不到的请求落到这里: 头像代理与附件预览。
			Handler: app.assetHandler(),
		},

		// 从资源管理器拖入文件: 由前端按 --wails-drop-target 判断落点(网盘、写信附件)。
		DragAndDrop: &options.DragAndDrop{EnableFileDrop: true, DisableWebViewDrop: true},

		// 关闭窗口时缩到托盘(macOS 为菜单栏)继续收信; 真正退出走托盘菜单(macOS 另有 ⌘Q)。
		HideWindowOnClose: hideOnClose,
		StartHidden:       startHidden,
		// 程序已在托盘里运行时再次启动, 唤出已有窗口而不是开第二个实例 ——
		// 两个实例会争用同一个缓存库与推送连接。
		SingleInstanceLock: &options.SingleInstanceLock{
			UniqueId: config.InstanceID(),
			OnSecondInstanceLaunch: func(data options.SecondInstanceData) {
				// 从 mailto 链接或 .ics 文件再次启动时, 交给已运行的实例处理。
				if !app.handleArgs(data.Args) {
					app.showWindow()
				}
			},
		},

		// macOS 顶部菜单栏, 提供 ⌘Q/⌘W 及编辑快捷键; 其他平台为 nil。见 menu_darwin.go。
		Menu: appMenu(app),

		OnStartup: func(ctx context.Context) {
			// 先把窗口挪回上次的位置: 这时窗口已创建, 通常还没显示。见 window_state.go。
			mainWindow.restore(ctx)
			app.startup(ctx)
		},
		OnBeforeClose: func(ctx context.Context) bool {
			mainWindow.save(ctx, true)
			return false
		},
		OnShutdown: app.shutdown,
		OnDomReady: func(ctx context.Context) {
			mainWindow.domReady(startHidden)
			app.domReady(ctx)
			app.frameNavigated()
		},

		Bind: []any{app},

		// Wails 自己的日志 (WebView2 进程崩溃等) 进 czlmail.log, 渲染进程崩溃后自动重载。见 wails_log.go。
		Logger:             &wailsLogger{app: app},
		LogLevelProduction: logger.WARNING,

		Windows: &windows.Options{
			// 邮件正文是任意来源的 HTML, 窗口本身不做背景半透明,
			// 免得深色正文透出桌面影响可读性。
			WebviewIsTransparent: false,
			WindowIsTranslucent:  false,
		},
		Mac: &mac.Options{
			// 不用 TitleBarHiddenInset: 它带的 NSToolbar 会截走窗口最上面 38px 的点击 (实测), 顶行按钮点不动。
			// 不带工具栏时这片区域除红绿灯外都交给网页, 拖动靠前端的 titlebar 区域 (见 window_frame.go)。
			TitleBar: mac.TitleBarHidden(),
			// macOS 不经命令行传 mailto 链接与 .ics 文件, 而是发 Apple 事件给已运行(或刚启动)的实例。
			// 协议与文件类型在 build/darwin/Info.plist 声明。
			OnUrlOpen:  func(url string) { app.handleArgs([]string{url}) },
			OnFileOpen: func(path string) { app.handleArgs([]string{path}) },
		},
	}
	// 上次关闭时的窗口大小与是否最大化。
	mainWindow.load(app.log).startOptions(opts)

	if err := wails.Run(opts); err != nil {
		log.Fatalf("1 run application: %v", err)
	}
}
