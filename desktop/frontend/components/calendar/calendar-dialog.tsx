"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useEffect, useState } from "react";
import { Loader2 } from "lucide-react";
import { toast } from "sonner";

import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { api, errorMessage, type Calendar } from "@/lib/api";

/**
 * 日历在待办模块里叫「清单」(任务存在日历里, 与 CalDAV 客户端互通), 同一个对话框按 kind 换说法。
 */
export type CalendarDialogKind = "calendar" | "list";

const CALENDAR_COLORS = [
  "#5B7FA6",
  "#6E9A8A",
  "#9D6877",
  "#B08D57",
  "#7D6B91",
  "#5E8FA0",
  "#8A8F5E",
  "#A0725B",
];

function dialogLabels(kind: CalendarDialogKind) {
  return kind === "list"
    ? { create: t("新建清单"), edit: t("编辑清单"), name: t("清单名称"), created: t("已创建清单") }
    : { create: t("新建日历"), edit: t("编辑日历"), name: t("日历名称"), created: t("已创建日历") };
}

/** 新建或编辑日历 (名称与颜色)。onSaved 带上日历 id, 新建的清单据此选中。 */
export function CalendarDialog({
  target,
  kind = "calendar",
  onClose,
  onSaved,
}: {
  target: { accountId: string; calendar?: Calendar } | null;
  kind?: CalendarDialogKind;
  onClose: () => void;
  onSaved: (id: string) => void;
}) {
  useI18n();
  const [name, setName] = useState("");
  const [color, setColor] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!target) return;
    setName(target.calendar?.name ?? "");
    setColor(target.calendar?.color || CALENDAR_COLORS[0]);
    setBusy(false);
  }, [target]);

  if (!target) return null;
  const labels = dialogLabels(kind);

  async function submit() {
    if (!target || !name.trim() || busy) return;
    setBusy(true);
    try {
      const id = await api.saveCalendar(
        target.accountId,
        target.calendar?.id ?? "",
        name,
        color,
      );
      toast.success(target.calendar ? t("已保存") : labels.created);
      onSaved(id);
      onClose();
    } catch (err) {
      toast.error(errorMessage(err));
      setBusy(false);
    }
  }

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-sm">
        <DialogHeader>
          <DialogTitle>{target.calendar ? labels.edit : labels.create}</DialogTitle>
        </DialogHeader>
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            submit();
          }}
        >
          <Input
            autoFocus
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder={labels.name}
          />
          {/* 日历颜色是存到服务器的用户数据, 各客户端共用, 因此以色值保存。 */}
          <div className="flex flex-wrap gap-2">
            {CALENDAR_COLORS.map((c) => (
              <button
                key={c}
                type="button"
                aria-label={c}
                onClick={() => setColor(c)}
                className={`size-7 rounded-full border-2 ${color.toLowerCase() === c.toLowerCase() ? "border-foreground" : "border-transparent"}`}
                style={{ background: c }}
              />
            ))}
            <input
              type="color"
              value={/^#[0-9a-f]{6}$/i.test(color) ? color : "#5B7FA6"}
              onChange={(e) => setColor(e.target.value)}
              className="size-7 cursor-pointer rounded-full bg-transparent"
              aria-label={t("自定义颜色")}
            />
          </div>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              {t("取消")}</Button>
            <Button type="submit" disabled={!name.trim() || busy}>
              {busy && <Loader2 className="size-4 animate-spin" />}
              {t("确定")}</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

/** 删除日历的确认框。日历里的日程与任务会一起从服务器删除, 两种说法都要讲清楚。 */
export function DeleteCalendarDialog({
  calendar,
  kind = "calendar",
  onClose,
  onDeleted,
}: {
  calendar: Calendar | null;
  kind?: CalendarDialogKind;
  onClose: () => void;
  onDeleted: () => void;
}) {
  useI18n();
  const list = kind === "list";
  return (
    <AlertDialog open={calendar !== null} onOpenChange={(o) => !o && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{list ? t("删除清单") : t("删除日历")}</AlertDialogTitle>
          <AlertDialogDescription>
            {list
              ? t("确定删除清单「{0}」？它就是日历里的同名日历，其中的全部任务与日程会一并从服务器删除，无法恢复。", calendar?.name)
              : t("确定删除「{0}」？其中的全部日程与任务会一并从服务器删除，无法恢复。", calendar?.name)}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t("取消")}</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            onClick={async () => {
              if (!calendar) return;
              try {
                await api.deleteCalendar(calendar.accountId, calendar.id);
                toast.success(list ? t("已删除清单") : t("已删除日历"));
                onDeleted();
              } catch (err) {
                toast.error(errorMessage(err));
              }
            }}
          >
            {t("删除")}</AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
