import type { Metadata, Viewport } from "next";

import { LocaleProvider } from "@/components/locale-provider";
import { SelectionGuard } from "@/components/selection-guard";
import { Toaster } from "@/components/ui/sonner";
import { TooltipProvider } from "@/components/ui/tooltip";
import { WindowControls } from "@/components/window-controls";
import { appShellBootScript } from "@/lib/app-selection";
import { nativeBootScript } from "@/lib/native-bridge";
import { themeBootScript } from "@/lib/theme";

import "./globals.css";

// 移动端壳: 铺满刘海与 Home 指示条区域 (安全区由各处 env(safe-area-inset-*) 让出);
// 禁止缩放, 否则 iOS 聚焦 16px 以下的输入框时会自动放大整页。
export const viewport: Viewport = {
  width: "device-width",
  initialScale: 1,
  maximumScale: 1,
  // 应用界面不缩放 (双击、捏合); 不能改用 CSS touch-action: 它会让左缘侧滑的 touchmove 无法拦截 (见 lib/use-edge-swipe.ts)。
  userScalable: false,
  viewportFit: "cover",
};

export const metadata: Metadata = {
  title: "CZL Mail",
  description: "Stalwart 邮箱桌面客户端",
};

// iPad 的 navigator.platform 也是 MacIntel, 要排除原生壳 (native 类由 nativeBootScript 先挂上)。
// win 只在桌面壳里打 (窗口无边框, 见 desktop/src-tauri/src/window.rs): 浏览器直开 next dev 时有系统窗口按钮。
// desktop 是桌面壳标记, 不分系统; 与 mac 一起出现时左上角不放 Logo、给红绿灯让位 (app-shell.tsx), 浏览器与平板照旧。
const platformBootScript = `(function(){var c=document.documentElement.classList;if(c.contains("native"))return;
var d=!!(window.runtime||window.WailsInvoke);if(d)c.add("desktop");
if(/Mac/.test(navigator.platform))c.add("mac");
else if(/Win/.test(navigator.platform)&&d)c.add("win");})();`;

export default function RootLayout({ children }: LayoutProps<"/">) {
  return (
    <html
      lang="zh-CN"
      // motion-soft: 弹窗、菜单、Toast 的柔和进出场 (globals.css)。
      className="h-full antialiased motion-soft"
      // 首帧前的内联脚本会改 class，服务端导出的 HTML 与之必然不一致，属预期。
      suppressHydrationWarning
    >
      <head>
        {/* 同步执行，赶在首帧绘制前把 dark class 挂上，避免暗色用户启动时闪白。 */}
        {/* 移动端壳里装上 window.go / window.runtime, 必须先于一切绑定调用。 */}
        <script dangerouslySetInnerHTML={{ __html: nativeBootScript }} />
        {/* 客户端里界面文字默认不可选 (globals.css 的 html[data-app-shell]), 要在 nativeBootScript 之后。 */}
        <script dangerouslySetInnerHTML={{ __html: appShellBootScript }} />
        <script dangerouslySetInnerHTML={{ __html: themeBootScript }} />
        {/* 窗口没有独立标题栏: macOS 红绿灯浮在左上角、Windows 窗口按钮自绘在右上角, 赶在首帧前打上平台标记好让出位置。 */}
        <script dangerouslySetInnerHTML={{ __html: platformBootScript }} />
      </head>
      {/* 主壳锁死视口高度并禁止整页滚动: 三栏各自内部滚动,
          否则邮件列表变长会把整个窗口撑出滚动条, 侧栏与工具条跟着跑掉。 */}
      <body className="h-full overflow-hidden">
        <SelectionGuard />
        <LocaleProvider>
          <TooltipProvider delayDuration={300}>
            <div className="h-full pt-[env(safe-area-inset-top)]">{children}</div>
            <WindowControls />
            <Toaster position="bottom-right" />
          </TooltipProvider>
        </LocaleProvider>
      </body>
    </html>
  );
}
