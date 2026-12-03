"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { send } from "@/lib/app-bus";
import { isNative } from "@/lib/native-bridge";
import { SHORTCUT_ACTIONS, formatKeys, sendShortcutText, shortcutLabel, useShortcuts } from "@/lib/shortcuts";

/** 键位来自 lib/shortcuts (mail-shell 与写信面板按同一张表处理按键); Esc、Alt+F10 与列表的多选键是固定的。 */
export function ShortcutsDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  useI18n();
  const keys = useShortcuts();
  const rows = [
    // 「发送」只在写邮件时有用, 放在下面写邮件的几行里。
    ...SHORTCUT_ACTIONS.filter((action) => action !== "send").map((action) => ({ id: action, keys: formatKeys(keys[action]), action: shortcutLabel(action) })),
    { id: "escape", keys: "Esc", action: t("退出全屏阅读 / 关闭对话框") },
    // 列表的多选与翻页是固定的, 同 Outlook / Windows 资源管理器 (见 mail-shell)。
    { id: "selectAll", keys: "Ctrl+A", action: t("选择列表里的全部邮件") },
    { id: "extend", keys: "Shift+↑ / Shift+↓", action: t("扩展选择") },
    { id: "jump", keys: "Home / End / PgUp / PgDn", action: t("跳到第一封、最后一封或翻一页（加 Shift 扩展选择）") },
    { id: "focusOnly", keys: "Ctrl+↑ / Ctrl+↓", action: t("移动焦点而不改变选择") },
    { id: "toggleOne", keys: "Ctrl+Space", action: t("选择或取消选择焦点所在的邮件") },
    { id: "click", keys: t("Ctrl+点击 / Shift+点击"), action: t("加选一封 / 选择一个区间") },
    { id: "clearSelection", keys: "Esc", action: t("取消多选") },
    { id: "send", keys: sendShortcutText(keys.send), action: shortcutLabel("send") },
    { id: "toolbar", keys: "Alt+F10", action: t("写邮件时跳到格式工具条") },
  ];
  return (
    <Dialog open={open} onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{t("键盘快捷键")}</DialogTitle>
        </DialogHeader>
        <ul className="flex flex-col">
          {rows.map((s) => (
            <li
              key={s.id}
              className="border-border flex items-center justify-between border-b py-2 text-sm last:border-b-0"
            >
              <span>{s.action}</span>
              {s.keys ? (
                <kbd className="bg-secondary rounded-sm px-2 py-0.5 font-mono text-xs">{s.keys}</kbd>
              ) : (
                <span className="text-muted-foreground text-xs">{t("未设置")}</span>
              )}
            </li>
          ))}
        </ul>
        {/* 移动端壳里没有这一页设置。 */}
        {!isNative() && (
          <DialogFooter>
            <Button
              variant="outline"
              size="sm"
              onClick={() => {
                onClose();
                send("navigate", { module: "settings" });
                // 设置模块第一次打开时才挂载, 等它订阅上再发 (同 app-shell 里打开「关于」的做法)。
                setTimeout(() => send("openSettings", { section: "shortcuts" }), 0);
              }}
            >
              {t("自定义快捷键…")}
            </Button>
          </DialogFooter>
        )}
      </DialogContent>
    </Dialog>
  );
}
