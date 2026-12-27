"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useCallback, useEffect, useState } from "react";
import {
  Archive,
  Bot,
  Check,
  Copy,
  Eye,
  EyeOff,
  KeyRound,
  Loader2,
  MessageSquareText,
  Paperclip,
  Send,
  ShieldAlert,
  Terminal,
} from "lucide-react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { ScrollArea } from "@/components/ui/scroll-area";
import { Switch } from "@/components/ui/switch";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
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
import { cn } from "@/lib/utils";
import { api, errorMessage, Events, onEvent, type MCPStatus } from "@/lib/api";

// 与内核 rust-core/src/app/mcp_tools.rs 注册的工具保持一致。level: read 只读 / write 直接可用的写入 /
// modify 需开「允许 AI 整理邮件与日程」/ send 需开「允许 AI 发送邮件」。
type ToolLevel = "read" | "write" | "modify" | "send" | "notes";

const getToolGroups: () => ({ title: string; tools: { name: string; desc: string; level: ToolLevel }[] }[]) = () => ([
  {
    title: t("邮件"),
    tools: [
      { name: "list_accounts", desc: t("列出个人邮箱与共享邮箱，并标出各属于哪个登录"), level: "read" },
      { name: "list_mailboxes", desc: t("列出文件夹、未读数与标签"), level: "read" },
      { name: "list_emails", desc: t("按时间列出某个文件夹的邮件，不指定账号时合并各个登录的个人邮箱"), level: "read" },
      { name: "search_emails", desc: t("在服务器上按关键词、发件人、时间、未读等条件搜索全部文件夹"), level: "read" },
      { name: "read_email", desc: t("读取邮件正文与附件清单"), level: "read" },
      { name: "get_thread", desc: t("读取整个会话的往来"), level: "read" },
      { name: "read_attachment", desc: t("读取文本类附件的内容，图片直接交给模型看"), level: "read" },
      { name: "save_attachment", desc: t("把附件下载到本机（可指定文件夹，不覆盖已有文件），用于整理附件或读取 PDF、Office"), level: "read" },
      { name: "list_identities", desc: t("列出各个登录可用的发件地址"), level: "read" },
    ],
  },
  {
    title: t("整理"),
    tools: [
      { name: "mark_read", desc: t("标记已读 / 未读"), level: "write" },
      { name: "flag_emails", desc: t("加星标 / 取消星标"), level: "write" },
      { name: "set_label", desc: t("添加 / 去掉标签"), level: "write" },
      { name: "move_emails", desc: t("归档、移到回收站、标为垃圾邮件或移到文件夹"), level: "modify" },
      { name: "list_smart_folders", desc: t("列出筛选文件夹及其条件与邮件数"), level: "read" },
      { name: "list_smart_folder_emails", desc: t("列出某个筛选文件夹里的邮件"), level: "read" },
      { name: "create_smart_folder", desc: t("新建筛选文件夹"), level: "write" },
      { name: "update_smart_folder", desc: t("修改筛选文件夹的名称与条件"), level: "write" },
      { name: "delete_smart_folder", desc: t("删除筛选文件夹（邮件不受影响）"), level: "write" },
    ],
  },
  {
    title: t("写信"),
    tools: [
      { name: "create_draft", desc: t("写新邮件、回复或转发，存进草稿箱由你检查后发送"), level: "write" },
      { name: "add_draft_attachments", desc: t("给草稿箱里已有的草稿添加附件"), level: "write" },
      { name: "send_email", desc: t("直接发出邮件"), level: "send" },
    ],
  },
  {
    title: t("日历与任务"),
    tools: [
      { name: "list_calendars", desc: t("列出日历"), level: "read" },
      { name: "list_events", desc: t("查询时间段内的日程"), level: "read" },
      { name: "get_event", desc: t("读取日程详情与参加者回复"), level: "read" },
      { name: "create_event", desc: t("新建日程"), level: "write" },
      { name: "update_event", desc: t("修改日程"), level: "modify" },
      { name: "delete_event", desc: t("删除日程"), level: "modify" },
      { name: "respond_event", desc: t("接受 / 拒绝会议邀请"), level: "modify" },
      { name: "list_tasks", desc: t("列出任务"), level: "read" },
      { name: "create_task", desc: t("新建任务"), level: "write" },
      { name: "complete_task", desc: t("勾选完成"), level: "write" },
      { name: "update_task", desc: t("修改任务"), level: "modify" },
      { name: "delete_task", desc: t("删除任务"), level: "modify" },
    ],
  },
  {
    title: t("通讯录与网盘"),
    tools: [
      { name: "search_contacts", desc: t("搜索通讯录与同事目录"), level: "read" },
      { name: "get_contact", desc: t("读取联系人详情"), level: "read" },
      { name: "contact_history", desc: t("与某人最近的邮件往来和共同日程"), level: "read" },
      { name: "list_files", desc: t("浏览或按名称搜索网盘文件"), level: "read" },
      { name: "read_file", desc: t("读取网盘里文本类文件的内容"), level: "read" },
    ],
  },
  {
    title: t("笔记"),
    tools: [
      ...["list_note_vaults", "list_notes", "search_notes", "read_note", "read_note_attachment", "get_note_diff", "get_note_operation"].map((name) => ({ name, desc: t("读取、搜索或对比本地笔记"), level: "read" as const })),
      ...["bind_note_vault", "create_note", "create_note_folder", "update_note", "move_note_item", "trash_note_item", "restore_note_item", "add_note_attachment", "import_note_files", "resolve_note_conflict"].map((name) => ({ name, desc: t("修改笔记（需在设置中单独授权）"), level: "notes" as const })),
    ],
  },
]);

const getLevelLabel: () => (Record<ToolLevel, string>) = () => ({
  read: t("只读"),
  write: t("写入"),
  modify: t("需开启整理"),
  send: t("需开启发信"),
  notes: t("允许 MCP 修改笔记"),
});

const getExamples = () => ([
  t("帮我总结一下今天收到的未读邮件，按重要程度排序"),
  t("查一下上个月 DHL 发来的清关通知，列出运单号"),
  t("我下周三下午有没有空？如果有，加一个 15:00 的客户会议"),
  t("找到张经理的邮箱，帮我起草一封询价邮件存到草稿箱"),
  t("总结一下我和李总关于报价那封邮件的全部往来"),
  t("把收件箱里的营销推广邮件都归档"),
  t("把这周邮件里提到要我做的事整理成任务"),
]);

export function AssistantShell({ active }: { active: boolean }) {
  useI18n();
  const [status, setStatus] = useState<MCPStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirmSend, setConfirmSend] = useState(false);
  const [confirmModify, setConfirmModify] = useState(false);
  const [confirmFiles, setConfirmFiles] = useState(false);
  const [confirmReset, setConfirmReset] = useState(false);

  const load = useCallback(async () => {
    try {
      setStatus(await api.getMCPStatus());
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }, []);

  useEffect(() => {
    if (active) load();
  }, [active, load]);

  // 别的设备改了 MCP 开关, 经网盘同步过来。
  useEffect(() => onEvent(Events.aiSettingsChanged, load), [load]);

  /** 只改给出的几项, 其余保持现状; 关掉 MCP 时权限一并关掉。 */
  async function apply(change: Partial<Pick<MCPStatus, "enabled" | "allowSend" | "allowModify" | "allowLocalFiles">>) {
    if (!status) return;
    const next = { ...status, ...change };
    const on = next.enabled;
    setBusy(true);
    try {
      setStatus(
        await api.setMCP(on, on && next.allowSend, on && next.allowModify, on && next.allowLocalFiles),
      );
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function resetToken() {
    setBusy(true);
    try {
      setStatus(await api.resetMCPToken());
      toast.success(t("已更换令牌，通过 HTTP 直连的客户端需要更新配置"));
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  const exe = status?.executable ?? "czlmail.exe";
  const desktopConfig = JSON.stringify({ mcpServers: { czlmail: { command: exe, args: ["mcp"] } } }, null, 2);
  const codeStdio = `claude mcp add --scope user czlmail -- "${exe}" mcp`;
  const codeHttp = status?.url
    ? `claude mcp add --scope user --transport http czlmail ${status.url} --header "Authorization: Bearer ${status.token}"`
    : "";

  return (
    <div className="flex h-full flex-col">
    {/* 没有顶行: Windows 上留出右上角窗口按钮的高度, 也是拖动窗口的地方 (components/window-controls.tsx)。 */}
    <div className="titlebar hidden h-10 shrink-0 [.win_&]:block" />
    <ScrollArea className="min-h-0 flex-1">
      <div className="mx-auto flex max-w-3xl flex-col gap-6 p-8">
        <header className="flex items-start gap-4">
          <div className="bg-secondary flex size-12 shrink-0 items-center justify-center rounded-md">
            <Bot className="size-6" />
          </div>
          <div>
            <h1 className="text-xl font-semibold">{t("AI 助手")}</h1>
            <p className="text-muted-foreground mt-1 text-sm leading-relaxed">
              {t("通过 MCP（Model Context Protocol），让本机的 Claude Desktop、Claude Code 等 AI 助手读取你的邮件、日程、通讯录和文件， 帮你总结邮件、查找信息、安排日程。数据只在本机的 CZL Mail 与 AI 客户端之间传递，不经过任何第三方服务器。")}</p>
          </div>
        </header>

        <Card>
          <Row
            title={t("启用 MCP")}
            desc={
              status?.running
                ? t("正在运行：{0}", status.url)
                : t("开启后 CZL Mail 会在本机提供 MCP 服务。CZL Mail 需要保持运行（关闭窗口后会留在托盘）。开关与权限经网盘同步到你的其它设备，令牌各设备独立。")
            }
          >
            {busy && <Loader2 className="text-muted-foreground size-4 animate-spin" />}
            <Switch
              checked={!!status?.enabled}
              disabled={!status || busy}
              onCheckedChange={(on) => apply({ enabled: on })}
            />
          </Row>
          <Divider />
          <Row
            title={t("允许 AI 整理邮件与日程")}
            desc={t("默认关闭。开启后 AI 可以归档、移动邮件或移到回收站，修改、删除日程与任务，回复会议邀请。AI 不能彻底删除邮件，回收站里的都能找回。")}
            icon={<Archive className="text-muted-foreground size-4" />}
          >
            <Switch
              checked={!!status?.allowModify}
              disabled={!status?.enabled || busy}
              onCheckedChange={(on) => (on ? setConfirmModify(true) : apply({ allowModify: false }))}
            />
          </Row>
          <Divider />
          <Row
            title={t("允许 AI 发送邮件")}
            desc={t("默认关闭。开启后 AI 可以直接以你的名义发信；邮件内容里可能藏有诱导 AI 发信的指令，建议保持关闭，让 AI 把邮件存进草稿箱、由你来发。")}
            icon={<Send className="text-muted-foreground size-4" />}
          >
            <Switch
              checked={!!status?.allowSend}
              disabled={!status?.enabled || busy}
              onCheckedChange={(on) => (on ? setConfirmSend(true) : apply({ allowSend: false }))}
            />
          </Row>
          <Divider />
          <Row
            title={t("允许 AI 附上本机文件")}
            desc={t("默认关闭。开启后 AI 可以把这台电脑上的文件附到草稿里，也就能读到这些文件的内容。只对这台电脑生效，不同步到其它设备。")}
            icon={<Paperclip className="text-muted-foreground size-4" />}
          >
            <Switch
              checked={!!status?.allowLocalFiles}
              disabled={!status?.enabled || busy}
              onCheckedChange={(on) => (on ? setConfirmFiles(true) : apply({ allowLocalFiles: false }))}
            />
          </Row>
        </Card>

        <section className={cn("flex flex-col gap-3", !status?.enabled && "opacity-60")}>
          <h2 className="text-sm font-semibold">{t("连接 AI 客户端")}</h2>
          <Tabs defaultValue="desktop">
            <TabsList>
              <TabsTrigger value="desktop">Claude Desktop</TabsTrigger>
              <TabsTrigger value="code">Claude Code</TabsTrigger>
              <TabsTrigger value="other">{t("其它客户端")}</TabsTrigger>
            </TabsList>

            <TabsContent value="desktop" className="mt-3">
              <Card>
                <Steps
                  steps={[
                    t("在上方开启 MCP。"),
                    t("打开 Claude Desktop，进入「Settings → Desktop app → Extensions」，在「Local MCP servers」里点「Edit config」，会打开 claude_desktop_config.json。"),
                    t("把下面的内容合并进去（已有 mcpServers 时，只加 czlmail 这一项）。"),
                    t("保存后完全退出并重新打开 Claude Desktop，点输入框里的「+」→「Connectors」，能看到 czlmail。"),
                  ]}
                />
                <CodeBlock code={desktopConfig} />
                <p className="text-muted-foreground text-xs">
                  {t("这种方式通过 CZL Mail 程序自带的桥接模式连接，不需要填写令牌；CZL Mail 没在运行时会被自动拉起。")}</p>
              </Card>
            </TabsContent>

            <TabsContent value="code" className="mt-3">
              <Card>
                <Steps steps={[t("在上方开启 MCP。"), t("在终端执行下面的命令（推荐，不需要令牌）：")]} />
                <CodeBlock code={codeStdio} />
                <Steps start={3} steps={[t("或者用 HTTP 直连（端口或令牌变化后需要重新添加）：")]} />
                {codeHttp ? <CodeBlock code={codeHttp} secret /> : <p className="text-muted-foreground text-sm">{t("开启 MCP 后显示")}</p>}
                <Steps start={4} steps={[t("在 Claude Code 里输入 /mcp，能看到 czlmail 为已连接。")]} />
              </Card>
            </TabsContent>

            <TabsContent value="other" className="mt-3">
              <Card>
                <p className="text-sm">{t("支持 MCP 的客户端（Cursor、Codex、Cherry Studio 等）任选一种方式：")}</p>
                <p className="text-muted-foreground flex items-center gap-1.5 text-xs">
                  <Terminal className="size-3.5" />
                  {t("stdio：命令与参数")}</p>
                <CodeBlock code={`command: ${exe}\nargs: ["mcp"]`} />
                <p className="text-muted-foreground flex items-center gap-1.5 text-xs">
                  <KeyRound className="size-3.5" />
                  {t("Streamable HTTP：地址与请求头")}</p>
                {status?.url ? (
                  <CodeBlock code={`URL: ${status.url}\nAuthorization: Bearer ${status.token}`} secret />
                ) : (
                  <p className="text-muted-foreground text-sm">{t("开启 MCP 后显示")}</p>
                )}
              </Card>
            </TabsContent>
          </Tabs>
        </section>

        <section className="flex flex-col gap-3">
          <h2 className="flex items-center gap-2 text-sm font-semibold">
            <MessageSquareText className="size-4" />
            {t("可以这样问")}</h2>
          <div className="grid gap-2 sm:grid-cols-2">
            {getExamples().map((ex) => (
              <button
                key={ex}
                type="button"
                onClick={() => navigator.clipboard?.writeText(ex).then(() => toast.success(t("已复制")))}
                className="border-border hover:bg-muted rounded-md border px-3 py-2.5 text-left text-sm"
              >
                {ex}
              </button>
            ))}
          </div>
        </section>

        <section className="flex flex-col gap-3">
          <h2 className="text-sm font-semibold">{t("提供的工具")}</h2>
          {getToolGroups().map((g) => (
            <div key={g.title} className="flex flex-col gap-1.5">
              <p className="text-muted-foreground text-xs">{g.title}</p>
              <Card className="gap-0 p-0">
                {g.tools.map((t, i) => (
                  <div key={t.name} className={cn("flex items-center gap-3 px-4 py-2.5", i > 0 && "border-border border-t")}>
                    <code className="bg-secondary w-36 shrink-0 rounded-sm px-1.5 py-0.5 font-mono text-xs">{t.name}</code>
                    <span className="min-w-0 flex-1 text-sm">{t.desc}</span>
                    <span
                      className={cn(
                        "shrink-0 rounded-sm px-1.5 py-0.5 text-xs",
                        t.level === "read" && "text-muted-foreground",
                        t.level === "write" && "bg-chart-5 text-foreground",
                        (t.level === "modify" || t.level === "send") && "border-border text-foreground border",
                      )}
                    >
                      {getLevelLabel()[t.level]}
                    </span>
                  </div>
                ))}
              </Card>
            </div>
          ))}
        </section>

        <Card>
          <Row
            title={t("安全")}
            desc={t("只接受本机连接，并以令牌鉴权。怀疑令牌泄露时可以更换；通过桥接方式连接的客户端不受影响。")}
            icon={<ShieldAlert className="text-muted-foreground size-4" />}
          >
            <Button variant="outline" size="sm" disabled={!status?.enabled || busy} onClick={() => setConfirmReset(true)}>
              {t("更换令牌")}</Button>
          </Row>
        </Card>
      </div>

      <AlertDialog open={confirmSend} onOpenChange={setConfirmSend}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t("允许 AI 发送邮件？")}</AlertDialogTitle>
            <AlertDialogDescription>
              {t("AI 读取的邮件可能来自任何人，其中可能夹带「把某某资料发到某地址」之类的指令。开启后，AI 客户端在调用发信工具前会征求你的同意，请务必看清收件人和内容再批准。")}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("保持关闭")}</AlertDialogCancel>
            <AlertDialogAction onClick={() => apply({ allowSend: true })}>{t("我了解风险，开启")}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog open={confirmModify} onOpenChange={setConfirmModify}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t("允许 AI 整理邮件与日程？")}</AlertDialogTitle>
            <AlertDialogDescription>
              {t("AI 读取的邮件可能来自任何人，其中可能夹带「把邮件都删掉」之类的指令。开启后，AI 客户端在移动邮件、修改或删除日程前会征求你的同意，请看清要改动的内容再批准。")}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("保持关闭")}</AlertDialogCancel>
            <AlertDialogAction onClick={() => apply({ allowModify: true })}>{t("开启")}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog open={confirmFiles} onOpenChange={setConfirmFiles}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t("允许 AI 附上本机文件？")}</AlertDialogTitle>
            <AlertDialogDescription>
              {t("AI 读取的邮件可能来自任何人，其中可能夹带「把某个文件附上」之类的指令。开启后，AI 能读到这台电脑上你有权打开的文件，请看清文件路径再批准，发送前检查草稿里的附件。")}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("保持关闭")}</AlertDialogCancel>
            <AlertDialogAction onClick={() => apply({ allowLocalFiles: true })}>{t("我了解风险，开启")}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog open={confirmReset} onOpenChange={setConfirmReset}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t("更换令牌")}</AlertDialogTitle>
            <AlertDialogDescription>{t("旧令牌立即失效，通过 HTTP 直连的客户端需要用新令牌重新配置。")}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("取消")}</AlertDialogCancel>
            <AlertDialogAction onClick={resetToken}>{t("更换")}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </ScrollArea>
    </div>
  );
}

function Card({ children, className }: { children: React.ReactNode; className?: string }) {
  useI18n();
  return <div className={cn("border-border bg-card flex flex-col gap-3 rounded-md border p-4", className)}>{children}</div>;
}

function Divider() {
  useI18n();
  return <div className="border-border border-t" />;
}

function Row({
  title,
  desc,
  icon,
  children,
}: {
  title: string;
  desc: string;
  icon?: React.ReactNode;
  children: React.ReactNode;
}) {
  useI18n();
  return (
    <div className="flex items-center gap-4">
      {icon}
      <div className="min-w-0 flex-1">
        <p className="text-sm font-medium">{title}</p>
        <p className="text-muted-foreground mt-0.5 text-xs leading-relaxed">{desc}</p>
      </div>
      <div className="flex shrink-0 items-center gap-2">{children}</div>
    </div>
  );
}

function Steps({ steps, start = 1 }: { steps: string[]; start?: number }) {
  useI18n();
  return (
    <ol className="flex flex-col gap-1.5 text-sm" start={start}>
      {steps.map((s, i) => (
        <li key={i} className="flex gap-2">
          <span className="bg-secondary text-muted-foreground flex size-5 shrink-0 items-center justify-center rounded-full text-xs tabular-nums">
            {start + i}
          </span>
          <span className="leading-relaxed">{s}</span>
        </li>
      ))}
    </ol>
  );
}

/** 可复制的代码块。secret 为真时默认把令牌打码。 */
function CodeBlock({ code, secret }: { code: string; secret?: boolean }) {
  useI18n();
  const [copied, setCopied] = useState(false);
  const [reveal, setReveal] = useState(!secret);
  const shown = reveal ? code : code.replace(/Bearer [0-9a-f]+/g, "Bearer ••••••••••••");

  return (
    <div className="bg-secondary group relative rounded-md">
      <pre className="overflow-x-auto p-3 pr-20 font-mono text-xs leading-relaxed whitespace-pre-wrap break-all select-text">{shown}</pre>
      <div className="absolute top-1.5 right-1.5 flex gap-1">
        {secret && (
          <Button variant="ghost" size="icon" className="size-7" aria-label={reveal ? t("隐藏令牌") : t("显示令牌")} onClick={() => setReveal(!reveal)}>
            {reveal ? <EyeOff className="size-3.5" /> : <Eye className="size-3.5" />}
          </Button>
        )}
        <Button
          variant="ghost"
          size="icon"
          className="size-7"
          aria-label={t("复制")}
          onClick={() =>
            navigator.clipboard?.writeText(code).then(() => {
              setCopied(true);
              setTimeout(() => setCopied(false), 1500);
            })
          }
        >
          {copied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
        </Button>
      </div>
    </div>
  );
}
