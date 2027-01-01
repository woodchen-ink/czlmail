"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useEffect, useState } from "react";
import { CalendarDays, Check, Loader2, MailCheck, MailX, MapPin } from "lucide-react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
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
import { api, errorMessage, type EmailDetail, type Invite, type Unsubscribe } from "@/lib/api";
import { supports, useAccounts } from "@/lib/account-features";
import { send } from "@/lib/app-bus";
import { parseLocalDateTime, shortDate, hm } from "@/lib/date";

/**
 * 邮件头里的退订与回执信息。
 *
 * 正文在这些功能加入前就已缓存的邮件没有邮件头信息, 后台补查一次。
 */
export function useListHeaders(accountId: string, email: EmailDetail | null) {
  const [info, setInfo] = useState<Unsubscribe | null>(email?.unsubscribe ?? null);

  useEffect(() => {
    setInfo(email?.unsubscribe ?? null);
    if (email?.bodyFetched && !email.unsubscribe) {
      let cancelled = false;
      api
        .loadListHeaders(accountId, email.id)
        .then((u) => !cancelled && setInfo(u))
        .catch(() => {});
      return () => {
        cancelled = true;
      };
    }
  }, [accountId, email]);

  return info;
}

/** 邮件顶部需要用户处理的横幅: 日历邀请与已读回执请求。退订是阅读栏操作行里的按钮。 */
export function EmailBanners({
  accountId,
  email,
  info,
  ownAddresses,
}: {
  accountId: string;
  email: EmailDetail;
  info: Unsubscribe | null;
  /** 自己的发件地址; 自己发出的邮件不提示回执。 */
  ownAddresses: Set<string>;
}) {
  useI18n();
  const fromSelf = (email.from ?? []).some((a) => ownAddresses.has((a.email || "").toLowerCase()));
  // 回执是一封邮件: 服务器不能发信的账号不提示。
  const accounts = useAccounts();
  const canSend = supports(accounts?.find((a) => a.id === accountId), "submission");

  return (
    <>
      <InviteBanner accountId={accountId} email={email} />
      {info?.receiptTo && !email.mdnSent && !email.isDraft && !fromSelf && canSend && (
        <ReceiptBanner accountId={accountId} email={email} to={info.receiptTo} />
      )}
    </>
  );
}

function ReceiptBanner({ accountId, email, to }: { accountId: string; email: EmailDetail; to: string }) {
  useI18n();
  const [state, setState] = useState<"idle" | "busy" | "done">("idle");
  if (state === "done") return null;

  async function run(sendIt: boolean) {
    setState("busy");
    try {
      if (sendIt) {
        await api.sendReadReceipt(accountId, email.id);
        toast.success(t("已发送已读回执"));
      } else {
        await api.ignoreReadReceipt(accountId, email.id);
      }
      setState("done");
    } catch (err) {
      toast.error(errorMessage(err));
      setState("idle");
    }
  }

  return (
    <div className="border-border bg-secondary flex flex-wrap items-center gap-3 rounded-md border px-4 py-2.5 text-sm">
      <MailCheck className="text-muted-foreground size-4 shrink-0" />
      <span className="min-w-0 flex-1 max-md:min-w-48">
        {t("发件人请求已读回执")}<span className="text-muted-foreground">{t("（发送到{0}）", to)}</span>
      </span>
      <Button size="sm" variant="outline" className="h-7" disabled={state === "busy"} onClick={() => run(true)}>
        {state === "busy" && <Loader2 className="size-3.5 animate-spin" />}
        {t("发送回执")}</Button>
      <Button size="sm" variant="ghost" className="h-7" disabled={state === "busy"} onClick={() => run(false)}>
        {t("不发送")}</Button>
    </div>
  );
}

/** 邮件里的日历文件附件 (邀请); 类型可能带参数 (text/calendar; method=REQUEST)。 */
export function inviteAttachment(email: EmailDetail) {
  return (email.attachments ?? []).find((a) => {
    const t = (a.type || "").toLowerCase();
    return t.startsWith("text/calendar") || t === "application/ics" || (a.name || "").toLowerCase().endsWith(".ics");
  });
}

export function hasInvite(email: EmailDetail) {
  return !!inviteAttachment(email);
}

const invitesInFlight = new Map<string, Promise<Invite | null>>();

/**
 * 让服务器解析邮件里的邀请 (CalendarEvent/parse)。邀请横幅与日程建议卡片同时挂载, 在途的请求共用一个;
 * 完成即丢掉, 回复邀请后重新打开邮件时取的是新状态。
 */
export function loadInvite(accountId: string, emailId: string): Promise<Invite | null> {
  const key = `${accountId}/${emailId}`;
  let p = invitesInFlight.get(key);
  if (!p) {
    p = api
      .getInvite(accountId, emailId)
      .then((inv) => inv ?? null)
      .finally(() => invitesInFlight.delete(key));
    invitesInFlight.set(key, p);
  }
  return p;
}

function InviteBanner({ accountId, email }: { accountId: string; email: EmailDetail }) {
  useI18n();
  const [invite, setInvite] = useState<Invite | null>(null);
  const [busy, setBusy] = useState("");

  useEffect(() => {
    if (!email.bodyFetched || !hasInvite(email)) return;
    let cancelled = false;
    loadInvite(accountId, email.id)
      .then((inv) => !cancelled && setInvite(inv))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [accountId, email]);

  if (!invite) return null;

  const start = invite.start ? parseLocalDateTime(invite.start) : null;
  const end = invite.end ? parseLocalDateTime(invite.end) : null;
  const when = start
    ? invite.allDay
      ? t("{0}{1} 全天", shortDate(start), end && end.getTime() - start.getTime() > 86400000 ? ` – ${shortDate(new Date(end.getTime() - 86400000))}` : "")
      : `${shortDate(start)} ${hm(start)}${end ? ` – ${hm(end)}` : ""}`
    : "";

  async function act(status: "" | "accepted" | "tentative" | "declined") {
    if (!invite) return;
    setBusy(status || "add");
    try {
      const eventId = await api.addInviteToCalendar(accountId, email.id, status);
      toast.success(
        status === "accepted" ? t("已接受邀请") : status === "tentative" ? t("已回复暂定") : status === "declined" ? t("已拒绝邀请") : t("已加入日历"),
      );
      setInvite({ ...invite, eventId, myStatus: status || invite.myStatus } as Invite);
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setBusy("");
    }
  }

  return (
    <div className="border-border bg-secondary flex flex-wrap items-center gap-3 rounded-md border px-4 py-3">
      <CalendarDays className="text-accent size-5 shrink-0" />
      <div className="min-w-0 flex-1">
        <p className="truncate text-sm font-medium">
          {invite.cancelled ? t("日程已取消：") : t("日历邀请：")}
          {invite.title || t("(无标题)")}
        </p>
        <p className="text-muted-foreground flex flex-wrap items-center gap-x-3 text-xs">
          {when && <span className="tabular-nums">{when}</span>}
          {invite.location && (
            <span className="flex items-center gap-1">
              <MapPin className="size-3" />
              {invite.location}
            </span>
          )}
          {invite.organizer && <span>{t("组织者{0}", invite.organizer)}</span>}
          {invite.recurring && <span>{t("重复日程")}</span>}
        </p>
      </div>
      {!invite.cancelled && (
        /* 手机上按钮另起一行, 否则把日程文字挤成一字一行。 */
        <div className="flex flex-wrap gap-1.5 max-md:w-full max-md:gap-2">
          {(["accepted", "tentative", "declined"] as const).map((s) => (
            <Button
              key={s}
              size="sm"
              variant={invite.myStatus === s ? "default" : "outline"}
              className="h-7"
              disabled={!!busy}
              onClick={() => act(s)}
            >
              {busy === s ? <Loader2 className="size-3.5 animate-spin" /> : invite.myStatus === s ? <Check className="size-3.5" /> : null}
              {{ accepted: t("接受"), tentative: t("暂定"), declined: t("拒绝") }[s]}
            </Button>
          ))}
          {invite.eventId ? (
            <Button size="sm" variant="ghost" className="h-7" onClick={() => send("navigate", { module: "calendar" })}>
              {t("在日历中查看")}</Button>
          ) : (
            <Button size="sm" variant="ghost" className="h-7" disabled={!!busy} onClick={() => act("")}>
              {busy === "add" && <Loader2 className="size-3.5 animate-spin" />}
              {t("仅加入日历")}</Button>
          )}
        </div>
      )}
    </div>
  );
}

/** 订阅邮件的退订按钮, 放在阅读栏操作行右侧。 */
export function UnsubscribeButton({ accountId, email, info }: { accountId: string; email: EmailDetail; info: Unsubscribe | null }) {
  useI18n();
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);

  if (!info || (!info.http && !info.mailto)) return null;

  const how = info.oneClick
    ? t("会直接向发件方发送退订请求，无需打开网页。")
    : info.mailto
      ? t("会从你的邮箱向 {0} 发送一封退订邮件。", info.mailto.replace(/^mailto:/i, "").split("?")[0])
      : t("会在浏览器中打开发件方的退订页面。");

  async function run() {
    setBusy(true);
    try {
      const mode = await api.unsubscribe(accountId, email.id);
      setDone(true);
      toast.success(mode === "opened" ? t("已打开退订页面，请在网页上完成退订") : t("已发送退订请求"));
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      {done ? (
        <span className="text-muted-foreground flex h-7 items-center gap-1 px-2 text-xs">
          <Check className="size-3.5" />
          {t("已退订")}</span>
      ) : (
        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              variant="ghost"
              size="sm"
              className="text-muted-foreground h-7 px-2"
              onClick={() => setConfirm(true)}
              disabled={busy}
            >
              {busy ? <Loader2 className="size-4 animate-spin" /> : <MailX className="size-4" />}
              {t("退订")}</Button>
          </TooltipTrigger>
          <TooltipContent>{t("这是一封订阅邮件")}</TooltipContent>
        </Tooltip>
      )}
      <AlertDialog open={confirm} onOpenChange={setConfirm}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t("退订这类邮件")}</AlertDialogTitle>
            <AlertDialogDescription>{t("{0}只对可信的发件方使用退订；垃圾邮件请标记为垃圾邮件。", how)}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("取消")}</AlertDialogCancel>
            <AlertDialogAction onClick={run}>{t("退订")}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}
