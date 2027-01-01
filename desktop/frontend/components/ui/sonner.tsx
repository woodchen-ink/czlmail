"use client"

import { useTheme } from "next-themes"
import { Toaster as Sonner, type ToasterProps } from "sonner"
import { useCompact } from "@/lib/use-compact"
import { CircleCheckIcon, InfoIcon, TriangleAlertIcon, OctagonXIcon, Loader2Icon } from "lucide-react"

const Toaster = ({ ...props }: ToasterProps) => {
  const { theme = "system" } = useTheme()
  // 手机上贴顶 (让出刘海): 底部是模块栏与「写邮件」按钮, 贴底的提示会盖住它们。
  const compact = useCompact()
  // 手机: 贴着底部模块栏 / 操作栏上方, 「撤销」在拇指够得着的地方, 也不挡顶栏的返回; 右边留出悬浮的写信按钮。键盘弹起时在键盘上方。
  const mobile = compact
    ? {
        position: "bottom-center" as const,
        mobileOffset: { bottom: "calc(env(safe-area-inset-bottom) + var(--keyboard-inset, 0px) + 72px)", left: "12px", right: "84px" },
      }
    : {}

  return (
    <Sonner
      theme={theme as ToasterProps["theme"]}
      className="toaster group"
      icons={{
        success: (
          <CircleCheckIcon className="size-4" />
        ),
        info: (
          <InfoIcon className="size-4" />
        ),
        warning: (
          <TriangleAlertIcon className="size-4" />
        ),
        error: (
          <OctagonXIcon className="size-4" />
        ),
        loading: (
          <Loader2Icon className="size-4 animate-spin" />
        ),
      }}
      style={
        {
          "--normal-bg": "var(--popover)",
          "--normal-text": "var(--popover-foreground)",
          "--normal-border": "var(--border)",
          "--border-radius": "var(--radius)",
        } as React.CSSProperties
      }
      toastOptions={{
        classNames: {
          toast: "cn-toast",
        },
      }}
      {...props}
      {...mobile}
    />
  )
}

export { Toaster }
