"use client";

import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

/** 手机顶栏: 56px 高, 两侧是 44px 的图标按钮, 中间标题。 */
export const MOBILE_BAR = "titlebar mobile-bar border-border flex h-14 shrink-0 items-center gap-1 border-b px-1.5";

/** 顶栏里的图标按钮: 点按范围 44×44, 图标 22px。 */
export function BarButton({
  icon: Icon,
  label,
  className,
  ...rest
}: { icon: React.ComponentType<{ className?: string }>; label: string } & Omit<React.ComponentProps<"button">, "children">) {
  return (
    <Button variant="ghost" size="icon" aria-label={label} className={cn("size-11 shrink-0 rounded-full", className)} {...rest}>
      <Icon className="size-5.5" />
    </Button>
  );
}

/** 贴底操作栏, 占底部模块栏的位置 (用它的界面要调 useImmersive)。 */
export function ActionBar({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div
      role="toolbar"
      aria-label={label}
      className="border-border bg-card flex shrink-0 border-t pb-[env(safe-area-inset-bottom)] [html.keyboard-open_&]:hidden"
    >
      {children}
    </div>
  );
}

/** 操作栏里的一格: 图标在上、文字在下, 整格可点。 */
export function ActionButton({
  icon: Icon,
  label,
  ...rest
}: { icon: React.ComponentType<{ className?: string }>; label: string } & Omit<React.ComponentProps<"button">, "children" | "className">) {
  return (
    <button
      type="button"
      className="text-foreground active:bg-muted focus-visible:ring-ring flex h-15 min-w-0 flex-1 flex-col items-center justify-center gap-1 text-[11px] font-medium focus-visible:ring-2 focus-visible:outline-none focus-visible:ring-inset disabled:opacity-40"
      {...rest}
    >
      <Icon className="size-5.5 shrink-0" />
      <span className="max-w-full truncate px-0.5">{label}</span>
    </button>
  );
}
