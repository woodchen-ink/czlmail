package main

import (
	"sync"
	"time"
)

// 主页面看门狗: 窗口里显示的必须是应用本身。主页面被导航到别处 (WebView2 自带的 failed + Reload 错误页等)
// 时不会有进程崩溃事件, 只有一次「导航完成」。每次导航完成后等前端报到 (ReportPageLoad),
// 等不到就说明窗口里不是应用, 导航回首页。导航完成只在桌面端触发 (main.go 的 OnDomReady)。

// pageLoadTimeout 是导航完成后等前端报到的时间。前端报到在挂载时发出, 不等会话恢复。
var pageLoadTimeout = 15 * time.Second

// reloadCooldown 内只自动重载一次: 一加载就出问题时留在原处, 不来回重载。
const reloadCooldown = time.Minute

type mainFrame struct {
	mu         sync.Mutex
	navs       uint64    // 主页面导航完成的次数
	lastReport time.Time // 前端最近一次报到
	lastReload time.Time
	// reload 把主页面导航回应用首页; 只在桌面端设置。
	reload func()
}

// ReportPageLoad 由前端每次加载时调用, 记下导航类型 (navigate / reload / back_forward) 与地址,
// 下次主页面跳走时能从日志看出是怎么跳的。
func (a *App) ReportPageLoad(navigation, url string) {
	a.log.Info("page loaded", "navigation", navigation, "url", url, "since_start", time.Since(processStart).Round(time.Millisecond))
	a.frame.mu.Lock()
	a.frame.lastReport = time.Now()
	a.frame.mu.Unlock()
}

// ReportPageLeave 由前端在页面离开 (pagehide) 时调用, 尽力而为: 页面卸载时这条消息可能发不出来。
// 有这条记录说明是页面自己离开的 (刷新、跳转), 没有则多半是进程崩溃。
func (a *App) ReportPageLeave(url string) {
	a.log.Info("page leaving", "url", url)
}

// frameNavigated 在主页面每次导航完成时调用。前端报到可能早于导航完成事件 (脚本在 load 之前就跑了),
// 所以按时间判断: 导航完成前后 pageLoadTimeout 内有过报到就算应用加载了。
func (a *App) frameNavigated() {
	f := &a.frame
	f.mu.Lock()
	f.navs++
	nav := f.navs
	f.mu.Unlock()
	at := time.Now()

	time.AfterFunc(pageLoadTimeout, func() {
		f.mu.Lock()
		stale := f.navs != nav // 之后又导航过, 由那次的计时判断
		loaded := f.lastReport.After(at.Add(-pageLoadTimeout))
		f.mu.Unlock()
		if !stale && !loaded {
			a.reloadMainFrame("main frame navigated but the app did not load", 0)
		}
	})
}

// reloadMainFrame 等 delay 后把主页面导航回应用首页, reloadCooldown 内只做一次。
func (a *App) reloadMainFrame(reason string, delay time.Duration) {
	f := &a.frame
	f.mu.Lock()
	if f.reload == nil {
		f.mu.Unlock()
		return
	}
	if time.Since(f.lastReload) < reloadCooldown {
		f.mu.Unlock()
		a.log.Warn("main frame failed again within a minute, not reloading", "reason", reason)
		return
	}
	f.lastReload = time.Now()
	reload := f.reload
	f.mu.Unlock()

	a.log.Warn("reloading main frame", "reason", reason)
	time.AfterFunc(delay, reload)
}
