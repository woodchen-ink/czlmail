"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useEffect, useRef, useState, type RefObject } from "react";
import { EditorContent, useEditor, useEditorState, type Editor } from "@tiptap/react";
import StarterKit from "@tiptap/starter-kit";
import { Color, TextStyle } from "@tiptap/extension-text-style";
import TextAlign from "@tiptap/extension-text-align";
import { Table, TableCell, TableHeader, TableRow } from "@tiptap/extension-table";
import { insertImageFiles, pastedImageFiles, ResizableImage } from "@/components/compose/resizable-image";
import { EditorContextMenu, isPasteKey, pasteFromClipboard, type EditorMenuRequest } from "@/components/compose/editor-clipboard";
import Placeholder from "@tiptap/extension-placeholder";
import { SpellLanguage } from "@/components/compose/spellcheck-plugin";
import {
  AlignCenter,
  AlignLeft,
  AlignRight,
  Bold,
  Code,
  Heading1,
  Heading2,
  Italic,
  Link2,
  List,
  ListOrdered,
  Palette,
  Quote,
  Redo2,
  RemoveFormatting,
  Strikethrough,
  Table as TableIcon,
  Underline as UnderlineIcon,
  Undo2,
} from "lucide-react";

import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { cn } from "@/lib/utils";

interface Props {
  content: string;
  placeholder?: string;
  onChange: (html: string) => void;
  onReady?: (editor: Editor) => void;
  className?: string;
  /** 工具条右侧的额外按钮(如 AI)。 */
  toolbarExtra?: React.ReactNode;
  /** 编辑器就绪后把光标放在正文开头。 */
  autoFocus?: boolean;
  /**
   * 正文和签名、引用一起在外层滚动时 (写信面板), 工具条吸顶, 长邮件往下写时不会被滚出视野。
   * 光标滚动定位时让出工具条的高度, 免得当前行被它挡住。
   */
  stickyToolbar?: boolean;
  /** 正文图片显示用的地址 (内嵌图片的 cid: 换成本地地址), 见 ResizableImage。 */
  resolveImageSrc?: (src: string) => string;
}

/**
 * 邮件正文编辑器。
 *
 * 文字颜色给一组固定色板: 邮件是发给别人看的, 收件人的客户端多为白底, 这里的颜色值是邮件内容
 * 本身而不是本应用的界面配色, 因此以内联值写入邮件 HTML。
 */
const TEXT_COLORS = ["#000000", "#444444", "#C0392B", "#D35400", "#B7950B", "#1E8449", "#1F618D", "#7D3C98"];

export function RichEditor({ content, placeholder, onChange, onReady, className, toolbarExtra, autoFocus, stickyToolbar, resolveImageSrc }: Props) {
  useI18n();
  const toolbarRef = useRef<HTMLDivElement>(null);
  const [menu, setMenu] = useState<EditorMenuRequest | null>(null);
  // 扩展只在创建编辑器时配置一次, 地址转换经 ref 读最新的。
  const resolveRef = useRef(resolveImageSrc);
  useEffect(() => {
    resolveRef.current = resolveImageSrc;
  }, [resolveImageSrc]);
  const editor = useEditor({
    immediatelyRender: false,
    extensions: [
      StarterKit.configure({
        link: { openOnClick: false, autolink: true, HTMLAttributes: { rel: "noopener noreferrer" } },
      }),
      TextStyle,
      Color,
      TextAlign.configure({ types: ["heading", "paragraph"] }),
      Table.configure({ resizable: false }),
      TableRow,
      TableHeader,
      TableCell,
      // 节点视图在编辑器里调用它, 不在渲染时读 ref。
      // eslint-disable-next-line react-hooks/refs
      ResizableImage.configure({ resolveSrc: (src) => resolveRef.current?.(src) ?? src }),
      Placeholder.configure({ placeholder: placeholder ?? "" }),
      SpellLanguage,
    ],
    content,
    // 交给 tiptap 在视图挂上之后再聚焦; onReady 时视图可能还没挂上, 那时调 focus() 不起作用。
    autofocus: autoFocus ? "start" : false,
    editorProps: {
      attributes: { class: "czl-editor min-h-48 outline-none px-4 py-3 text-sm leading-relaxed", "aria-keyshortcuts": "Alt+F10" },
      // 工具条吸顶时, 它会盖住滚动区域最上面的一截; 按工具条当前高度 (窄窗口里会换行) 留出边距。
      scrollMargin: stickyToolbar
        ? {
            get top() {
              return (toolbarRef.current?.offsetHeight ?? 0) + 8;
            },
            bottom: 8,
            left: 5,
            right: 5,
          }
        : undefined,
      // 只设 scrollMargin 不够: ProseMirror 只在光标越过 scrollThreshold (默认 0, 即滚动区域边缘) 时才滚动,
      // 光标停在工具条下面 (往上翻页、按上方向键、在被盖住的行里打字) 时不会动。被盖住的那一截也算越界。
      scrollThreshold: stickyToolbar
        ? {
            get top() {
              return (toolbarRef.current?.offsetHeight ?? 0) + 8;
            },
            bottom: 0,
            left: 0,
            right: 0,
          }
        : undefined,
      // Alt+F10 跳到格式工具条, 与 Word、TinyMCE、CKEditor 相同; 工具条里按 Esc 回到正文。
      handleKeyDown: (view, event) => {
        // Shift+Insert 自己从剪贴板读, 与 Ctrl+V 结果相同 (含只有截图的剪贴板)。
        if (isPasteKey(event)) {
          event.preventDefault();
          void pasteFromClipboard(view, !!resolveRef.current);
          return true;
        }
        if (event.key !== "F10" || !event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return false;
        const target = toolbarRef.current && currentToolbarItem(toolbarRef.current);
        if (!target) return false;
        event.preventDefault();
        target.focus();
        return true;
      },
      // 粘贴截图 (Win+Shift+S、Print Screen) 或复制的图片: 剪贴板里只有图片文件, 默认什么也不插入。
      // 只在能把图片转成内嵌部件的地方 (写信面板, 传了 resolveImageSrc) 接管, 签名编辑器里照旧。
      handlePaste: (view, event) => {
        if (!resolveRef.current) return false;
        const files = pastedImageFiles(event.clipboardData);
        if (files.length === 0) return false;
        event.preventDefault();
        void insertImageFiles({ view }, files);
        return true;
      },
    },
    onUpdate: ({ editor }) => onChange(editor.getHTML()),
  });

  useEffect(() => {
    if (editor && onReady) onReady(editor);
    // onReady 只在编辑器就绪时调用一次。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editor]);

  // 工具条在 DOM 里排在正文之后, 靠 order-first 显示在上方: 从主题按 Tab 直接进正文,
  // 正文里按 Tab 才到工具条。工具条整体只占一个 Tab 停靠点, 里面用方向键移动 (WAI-ARIA toolbar)。
  return (
    <div className={cn("flex min-h-0 flex-col", className)}>
      <EditorContent
        editor={editor}
        className="czl-scroll min-h-0 flex-1 overflow-y-auto"
        onContextMenu={(e) => {
          // 拼错的词由拼写菜单处理 (spellcheck-plugin 已 preventDefault)。
          if (e.defaultPrevented || !editor) return;
          e.preventDefault();
          setMenu({ x: e.clientX, y: e.clientY });
        }}
      />
      {editor && menu && (
        <EditorContextMenu editor={editor} request={menu} images={!!resolveImageSrc} onClose={() => setMenu(null)} />
      )}
      {editor && <Toolbar editor={editor} extra={toolbarExtra} containerRef={toolbarRef} sticky={stickyToolbar} />}
    </div>
  );
}

/** 工具条里可聚焦的按钮 (颜色、AI 菜单的弹出层挂在 body 下, 不在其中)。 */
function toolbarItems(el: HTMLElement): HTMLButtonElement[] {
  return Array.from(el.querySelectorAll<HTMLButtonElement>("button")).filter((b) => !b.disabled);
}

/** 工具条的 Tab 停靠点: 上次聚焦过的按钮, 没有就是第一个。 */
function currentToolbarItem(el: HTMLElement): HTMLButtonElement | undefined {
  const items = toolbarItems(el);
  return items.find((b) => b.tabIndex === 0) ?? items[0];
}

/**
 * 漫游焦点: 只有一个按钮 tabIndex=0。按钮来自本组件和外部传入的 extra, 撤销/重做会变成禁用,
 * 所以在 DOM 变化时重新整理, 而不是在各个按钮上写 tabIndex。
 */
function useRovingFocus(ref: RefObject<HTMLDivElement | null>) {
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    let current: HTMLElement | null = null;
    const sync = () => {
      const items = toolbarItems(el);
      if (!current || !items.includes(current as HTMLButtonElement)) current = items[0] ?? null;
      for (const b of el.querySelectorAll<HTMLButtonElement>("button")) b.tabIndex = b === current ? 0 : -1;
    };
    const onFocusIn = (e: FocusEvent) => {
      const target = e.target as HTMLElement;
      if (target instanceof HTMLButtonElement && el.contains(target)) {
        current = target;
        sync();
      }
    };
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(el, { subtree: true, childList: true, attributes: true, attributeFilter: ["disabled"] });
    el.addEventListener("focusin", onFocusIn);
    return () => {
      observer.disconnect();
      el.removeEventListener("focusin", onFocusIn);
    };
  }, [ref]);
}

function Toolbar({
  editor,
  extra,
  containerRef,
  sticky,
}: {
  editor: Editor;
  extra?: React.ReactNode;
  containerRef: RefObject<HTMLDivElement | null>;
  sticky?: boolean;
}) {
  useI18n();
  useRovingFocus(containerRef);
  const s = useEditorState({
    editor,
    selector: ({ editor: e }) => ({
      bold: e.isActive("bold"),
      italic: e.isActive("italic"),
      underline: e.isActive("underline"),
      strike: e.isActive("strike"),
      h1: e.isActive("heading", { level: 1 }),
      h2: e.isActive("heading", { level: 2 }),
      bullet: e.isActive("bulletList"),
      ordered: e.isActive("orderedList"),
      quote: e.isActive("blockquote"),
      code: e.isActive("codeBlock"),
      left: e.isActive({ textAlign: "left" }),
      center: e.isActive({ textAlign: "center" }),
      right: e.isActive({ textAlign: "right" }),
      link: e.isActive("link"),
      canUndo: e.can().undo(),
      canRedo: e.can().redo(),
    }),
  });

  const chain = () => editor.chain().focus();

  function setLink() {
    const prev = editor.getAttributes("link").href as string | undefined;
    const url = window.prompt(t("链接地址"), prev ?? "https://");
    if (url === null) return;
    if (url.trim() === "" || url.trim() === "https://") {
      chain().extendMarkRange("link").unsetLink().run();
      return;
    }
    chain().extendMarkRange("link").setLink({ href: url.trim() }).run();
  }

  function onKeyDown(e: React.KeyboardEvent<HTMLDivElement>) {
    const el = containerRef.current;
    // 弹出层里的按键也会经 React 树冒泡到这里, 只处理工具条本身的按钮。
    if (!el || !(e.target instanceof HTMLElement) || !el.contains(e.target)) return;
    if (e.key === "Escape") {
      e.preventDefault();
      editor.commands.focus();
      return;
    }
    const items = toolbarItems(el);
    const i = items.indexOf(e.target as HTMLButtonElement);
    if (i < 0) return;
    const next = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: items.length - 1 }[e.key];
    if (next === undefined) return;
    e.preventDefault();
    items[(next + items.length) % items.length].focus();
  }

  return (
    <div
      ref={containerRef}
      role="toolbar"
      aria-label={t("格式工具条")}
      onKeyDown={onKeyDown}
      className={cn(
        "border-border order-first flex shrink-0 flex-wrap items-center gap-0.5 border-b px-2 py-1.5 max-md:flex-nowrap max-md:overflow-x-auto max-md:[scrollbar-width:none]",
        sticky && "bg-background sticky top-0 z-10",
      )}
    >
      <Btn label={t("加粗")} active={s.bold} onClick={() => chain().toggleBold().run()}>
        <Bold />
      </Btn>
      <Btn label={t("斜体")} active={s.italic} onClick={() => chain().toggleItalic().run()}>
        <Italic />
      </Btn>
      <Btn label={t("下划线")} active={s.underline} onClick={() => chain().toggleUnderline().run()}>
        <UnderlineIcon />
      </Btn>
      <Btn label={t("删除线")} active={s.strike} onClick={() => chain().toggleStrike().run()}>
        <Strikethrough />
      </Btn>
      <Popover>
        <PopoverTrigger asChild>
          <button type="button" aria-label={t("文字颜色")} className={btnClass(false)}>
            <Palette />
          </button>
        </PopoverTrigger>
        <PopoverContent className="w-auto p-2" align="start">
          <div className="flex gap-1">
            {TEXT_COLORS.map((c) => (
              <button
                key={c}
                type="button"
                aria-label={c}
                className="border-border size-6 rounded-sm border"
                style={{ background: c }}
                onClick={() => chain().setColor(c).run()}
              />
            ))}
            <button
              type="button"
              className="border-border text-muted-foreground rounded-sm border px-1.5 text-xs"
              onClick={() => chain().unsetColor().run()}
            >
              {t("默认")}</button>
          </div>
        </PopoverContent>
      </Popover>
      <Sep />
      <Btn label={t("标题 1")} active={s.h1} onClick={() => chain().toggleHeading({ level: 1 }).run()}>
        <Heading1 />
      </Btn>
      <Btn label={t("标题 2")} active={s.h2} onClick={() => chain().toggleHeading({ level: 2 }).run()}>
        <Heading2 />
      </Btn>
      <Sep />
      <Btn label={t("无序列表")} active={s.bullet} onClick={() => chain().toggleBulletList().run()}>
        <List />
      </Btn>
      <Btn label={t("有序列表")} active={s.ordered} onClick={() => chain().toggleOrderedList().run()}>
        <ListOrdered />
      </Btn>
      <Btn label={t("引用")} active={s.quote} onClick={() => chain().toggleBlockquote().run()}>
        <Quote />
      </Btn>
      <Btn label={t("代码块")} active={s.code} onClick={() => chain().toggleCodeBlock().run()}>
        <Code />
      </Btn>
      <Sep />
      <Btn label={t("左对齐")} active={s.left} onClick={() => chain().setTextAlign("left").run()}>
        <AlignLeft />
      </Btn>
      <Btn label={t("居中")} active={s.center} onClick={() => chain().setTextAlign("center").run()}>
        <AlignCenter />
      </Btn>
      <Btn label={t("右对齐")} active={s.right} onClick={() => chain().setTextAlign("right").run()}>
        <AlignRight />
      </Btn>
      <Sep />
      <Btn label={t("链接")} active={s.link} onClick={setLink}>
        <Link2 />
      </Btn>
      <Btn label={t("插入表格")} onClick={() => chain().insertTable({ rows: 3, cols: 3, withHeaderRow: true }).run()}>
        <TableIcon />
      </Btn>
      <Btn label={t("清除格式")} onClick={() => chain().unsetAllMarks().clearNodes().run()}>
        <RemoveFormatting />
      </Btn>
      <Sep />
      <Btn label={t("撤销")} disabled={!s.canUndo} onClick={() => chain().undo().run()}>
        <Undo2 />
      </Btn>
      <Btn label={t("重做")} disabled={!s.canRedo} onClick={() => chain().redo().run()}>
        <Redo2 />
      </Btn>
      {extra && <div className="ml-auto flex items-center gap-1">{extra}</div>}
    </div>
  );
}

function btnClass(active: boolean) {
  return cn(
    "text-muted-foreground hover:bg-muted hover:text-foreground flex size-7 shrink-0 items-center justify-center rounded-sm [&_svg]:size-4 max-md:size-10 max-md:[&_svg]:size-5",
    "disabled:pointer-events-none disabled:opacity-40",
    active && "bg-muted text-foreground",
  );
}

function Btn({
  label,
  active = false,
  disabled,
  onClick,
  children,
}: {
  label: string;
  active?: boolean;
  disabled?: boolean;
  onClick: () => void;
  children: React.ReactNode;
}) {
  useI18n();
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <button type="button" aria-label={label} aria-pressed={active} disabled={disabled} onClick={onClick} className={btnClass(active)}>
          {children}
        </button>
      </TooltipTrigger>
      <TooltipContent>{label}</TooltipContent>
    </Tooltip>
  );
}

function Sep() {
  useI18n();
  return <span className="bg-border mx-1 h-4 w-px shrink-0" />;
}
