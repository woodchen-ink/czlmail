"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useEffect, useState } from "react";
import { Check, Loader2, Minus, ShieldAlert, ShieldCheck, X } from "lucide-react";

import {
  api,
  errorMessage,
  type Address,
  type AuthResult,
  type EmailDetail,
  type HeaderInfo,
} from "@/lib/api";
import { detailDate, fileSize } from "@/lib/format";
import { cn } from "@/lib/utils";

interface Props {
  accountId: string;
  email: EmailDetail;
  /** 自己的发件身份地址(小写)，列表里标出哪个是自己。 */
  ownAddresses: Set<string>;
}

const getMethodLabel: () => (Record<string, string>) = () => ({
  spf: "SPF",
  dkim: "DKIM",
  dmarc: "DMARC",
  iprev: t("反向 DNS"),
  arc: "ARC",
  "dkim-atps": "DKIM-ATPS",
});

const getResultLabel: () => (Record<string, string>) = () => ({
  pass: t("通过"),
  fail: t("失败"),
  softfail: t("软失败"),
  neutral: t("中性"),
  none: t("无"),
  temperror: t("临时错误"),
  permerror: t("永久错误"),
  policy: t("策略拒绝"),
  hardfail: t("失败"),
});

type Tone = "good" | "bad" | "neutral";

function tone(result: string): Tone {
  if (result === "pass") return "good";
  if (["fail", "softfail", "hardfail", "permerror", "policy"].includes(result)) return "bad";
  return "neutral";
}

const TONE_CLASS: Record<Tone, string> = {
  good: "text-success-strong",
  bad: "text-destructive-strong",
  neutral: "text-muted-foreground",
};

/**
 * 阅读栏「显示详情」: 收件路由、发件认证、标识符与邮件属性。
 *
 * 地址一律写全 —— 收件人是自己时，只有看到完整地址才知道对方发到了哪个邮箱(别名、共享账号)。
 * 认证与垃圾评分要现取邮件头(不落库)，取回之前先显示缓存里就有的部分。
 */
export function EmailDetails({ accountId, email, ownAddresses }: Props) {
  useI18n();
  // 结果按邮件记下, 切到另一封时旧结果自然失效, 不必在 effect 里先清空。
  const key = `${accountId}/${email.id}`;
  const [loaded, setLoaded] = useState<{ key: string; info: HeaderInfo | null; error: string } | null>(null);
  const info = loaded?.key === key ? loaded.info : null;
  const error = loaded?.key === key ? loaded.error : "";

  useEffect(() => {
    let cancelled = false;
    api
      .getHeaderInfo(accountId, email.id)
      .then((i) => !cancelled && setLoaded({ key: `${accountId}/${email.id}`, info: i, error: "" }))
      .catch(
        (err) => !cancelled && setLoaded({ key: `${accountId}/${email.id}`, info: null, error: errorMessage(err) }),
      );
    return () => {
      cancelled = true;
    };
  }, [accountId, email.id]);

  const from = email.from?.[0];
  // Sender 与 From 不同才有意义(代发)。
  const sender = info?.sender?.find((s) => s.email && s.email.toLowerCase() !== from?.email?.toLowerCase());
  const replyTo = (email.replyTo ?? []).filter((a) => a.email?.toLowerCase() !== from?.email?.toLowerCase());
  const references = info?.references ?? [];

  return (
    <div className="@container border-border bg-card rounded-md border px-4 py-3 text-xs">
      <div className="grid gap-x-8 gap-y-4 @2xl:grid-cols-2">
        <Section title={t("收件人与路由")}>
          <Row label={t("发件人")}>
            <AddressList list={email.from} own={ownAddresses} />
          </Row>
          {sender && (
            <Row label={t("代发")}>
              <AddressList list={[sender]} own={ownAddresses} />
            </Row>
          )}
          {replyTo.length > 0 && (
            <Row label={t("回复地址")}>
              <AddressList list={replyTo} own={ownAddresses} />
            </Row>
          )}
          <Row label={t("收件人")}>
            {email.to && email.to.length > 0 ? (
              <AddressList list={email.to} own={ownAddresses} />
            ) : (
              <span className="text-muted-foreground">{t("(未列出)")}</span>
            )}
          </Row>
          {email.cc && email.cc.length > 0 && (
            <Row label={t("抄送")}>
              <AddressList list={email.cc} own={ownAddresses} />
            </Row>
          )}
          {email.bcc && email.bcc.length > 0 && (
            <Row label={t("密送")}>
              <AddressList list={email.bcc} own={ownAddresses} />
            </Row>
          )}
          {info?.deliveredTo && info.deliveredTo.length > 0 && (
            <Row label={t("投递到")}>
              <span className="break-all">{info.deliveredTo.join("、")}</span>
            </Row>
          )}
          {info?.sentAt && <Row label={t("发送时间")}>{detailDate(info.sentAt)}</Row>}
          <Row label={t("接收时间")}>{detailDate(email.receivedAt)}</Row>
        </Section>

        <Section title={t("身份验证与安全")}>
          {error ? (
            <p className="text-destructive">{error}</p>
          ) : !info ? (
            <p className="text-muted-foreground flex items-center gap-1.5">
              <Loader2 className="size-3.5 animate-spin" />
              {t("正在读取邮件头")}</p>
          ) : (info.auth?.length ?? 0) === 0 && !info.spamVerdict ? (
            <p className="text-muted-foreground">{t("邮件头里没有认证结果")}</p>
          ) : (
            <div className="flex flex-wrap gap-1.5">
              {(info.auth ?? []).map((r, i) => (
                <AuthBadge key={i} result={r} />
              ))}
              {info.spamVerdict && <SpamBadge verdict={info.spamVerdict} score={info.spamScore} />}
            </div>
          )}
          {info?.authServer && (
            <p className="text-muted-foreground mt-1.5">{t("由{0}检查", info.authServer)}</p>
          )}
        </Section>

        <Section title={t("标识符与会话")}>
          {email.messageId && (
            <Row label={t("消息 ID")}>
              <Mono>{email.messageId}</Mono>
            </Row>
          )}
          {email.inReplyTo && (
            <Row label={t("回复于")}>
              <Mono>{email.inReplyTo}</Mono>
            </Row>
          )}
          {references.length > 0 && (
            <Row label={t("引用")}>
              <span title={references.join("\n")}>{t("{0}封邮件", references.length)}</span>
            </Row>
          )}
          <Row label={t("会话 ID")}>
            <Mono>{email.threadId}</Mono>
          </Row>
          <Row label={t("邮件 ID")}>
            <Mono>{email.id}</Mono>
          </Row>
        </Section>

        <Section title={t("邮件属性")}>
          <Row label={t("主题")}>{email.subject || t("(无主题)")}</Row>
          <Row label={t("大小")}>
            {fileSize(email.size) || "—"}
            {info?.contentType && <Mono className="text-muted-foreground ml-2">{info.contentType}</Mono>}
          </Row>
          {email.attachments && email.attachments.length > 0 && (
            <Row label={t("附件")}>{t("{0}个", email.attachments.length)}</Row>
          )}
        </Section>
      </div>
    </div>
  );
}

function Section({ title, children }: { title: string; children: React.ReactNode }) {
  useI18n();
  return (
    <section className="min-w-0">
      <h3 className="text-muted-foreground mb-2 font-medium">{title}</h3>
      <div className="flex flex-col gap-1.5">{children}</div>
    </section>
  );
}

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  useI18n();
  return (
    <div className="grid grid-cols-[4.5rem_minmax(0,1fr)] items-baseline gap-2">
      <span className="text-muted-foreground">{label}</span>
      <div className="min-w-0 text-sm">{children}</div>
    </div>
  );
}

function Mono({ children, className }: { children: React.ReactNode; className?: string }) {
  useI18n();
  return <span className={cn("font-mono text-xs break-all", className)}>{children}</span>;
}

function AddressList({ list, own }: { list: Address[] | undefined; own: Set<string> }) {
  useI18n();
  return (
    <span className="flex flex-col">
      {(list ?? []).map((a, i) => (
        <span key={i} className="break-all">
          {a.name && <span>{a.name} </span>}
          <span className={a.name ? "text-muted-foreground" : undefined}>
            {a.name ? `<${a.email}>` : a.email}
          </span>
          {own.has((a.email ?? "").toLowerCase()) && <span className="text-muted-foreground ml-1.5 text-xs">{t("(我)")}</span>}
        </span>
      ))}
    </span>
  );
}

function AuthBadge({ result }: { result: AuthResult }) {
  useI18n();
  const badgeTone = tone(result.result);
  const Icon = badgeTone === "good" ? Check : badgeTone === "bad" ? X : Minus;
  return (
    <span className="border-border flex items-center gap-1.5 rounded-sm border px-2 py-1">
      <Icon className={cn("size-3.5", TONE_CLASS[badgeTone])} />
      <span className="font-medium">{getMethodLabel()[result.method] ?? result.method.toUpperCase()}</span>
      <span className={TONE_CLASS[badgeTone]}>{getResultLabel()[result.result] ?? result.result}</span>
      {result.detail && <span className="text-muted-foreground break-all">· {result.detail}</span>}
      {result.policy && <span className="text-muted-foreground">{t("· 策略:{0}", result.policy)}</span>}
    </span>
  );
}

function SpamBadge({ verdict, score }: { verdict: string; score: string }) {
  useI18n();
  const spam = verdict === "spam";
  const Icon = spam ? ShieldAlert : ShieldCheck;
  const cls = spam ? TONE_CLASS.bad : TONE_CLASS.good;
  return (
    <span className="border-border flex items-center gap-1.5 rounded-sm border px-2 py-1">
      <Icon className={cn("size-3.5", cls)} />
      <span className="font-medium">{t("垃圾邮件评分")}</span>
      {score && <span className={cls}>{score}</span>}
      <span className="text-muted-foreground">· {spam ? t("疑似垃圾邮件") : t("正常")}</span>
    </span>
  );
}
