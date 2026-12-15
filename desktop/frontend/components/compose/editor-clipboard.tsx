"use client";

import type { Editor } from "@tiptap/react";
import type { EditorView } from "@tiptap/pm/view";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuShortcut,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { insertImageFiles, htmlHasText } from "@/components/compose/resizable-image";

/**
 * 从系统剪贴板粘贴到正文, 给 Ctrl+V 以外的入口用 (Shift+Insert、右键菜单「粘贴」)。
 *
 * 这些入口不保证带着和 Ctrl+V 一样的剪贴板数据 (截图常常只有图片), 这里统一用异步剪贴板接口读出来,
 * 再走与 Ctrl+V 相同的处理: 有文字的 HTML 照 HTML 粘贴, 只有图片时插入图片 (写信面板随后转成内嵌部件),
 * 其余按纯文本。images 为假 (签名编辑器) 时不插入图片文件。
 */
export async function pasteFromClipboard(view: EditorView, images: boolean) {
  let items: ClipboardItems;
  try {
    items = await navigator.clipboard.read();
  } catch {
    // 读不了整个剪贴板时至少粘贴文字。
    const text = await navigator.clipboard.readText().catch(() => "");
    if (text) view.pasteText(text);
    return;
  }
  let html = "";
  let text = "";
  let image: File | null = null;
  for (const item of items) {
    for (const type of item.types) {
      if (type === "text/html" && !html) html = await (await item.getType(type)).text();
      else if (type === "text/plain" && !text) text = await (await item.getType(type)).text();
      else if (type.startsWith("image/") && !image) image = new File([await item.getType(type)], "image.png", { type });
    }
  }
  if (image && images && !htmlHasText(html)) {
    await insertImageFiles({ view }, [image]);
    return;
  }
  if (html) view.pasteHTML(html);
  else if (text) view.pasteText(text);
}

/** Shift+Insert 粘贴 (Windows 的老键位), 与 Ctrl+V 结果相同。 */
export function isPasteKey(event: KeyboardEvent): boolean {
  return event.key === "Insert" && event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey;
}

export interface EditorMenuRequest {
  x: number;
  y: number;
}

/**
 * 正文的右键菜单: 剪切、复制、粘贴。应用关掉了 WebView 自带的右键菜单, 拼错的词另有拼写菜单。
 * 剪切与复制交给浏览器 (经编辑器自己的复制处理, 带格式), 粘贴读系统剪贴板。
 */
export function EditorContextMenu({
  editor,
  request,
  images,
  onClose,
}: {
  editor: Editor;
  request: EditorMenuRequest;
  images: boolean;
  onClose: () => void;
}) {
  useI18n();
  const empty = editor.state.selection.empty;
  const mod = /Mac/i.test(navigator.platform) ? "⌘" : "Ctrl+";
  const run = (command: "cut" | "copy") => {
    editor.view.focus();
    document.execCommand(command);
  };
  return (
    <DropdownMenu open onOpenChange={(open) => !open && onClose()}>
      <DropdownMenuTrigger asChild>
        <span aria-hidden className="pointer-events-none fixed size-0" style={{ left: request.x, top: request.y }} />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="w-48" onCloseAutoFocus={(e) => e.preventDefault()}>
        <DropdownMenuItem disabled={empty} onSelect={() => run("cut")}>
          {t("剪切")}
          <DropdownMenuShortcut>{mod}X</DropdownMenuShortcut>
        </DropdownMenuItem>
        <DropdownMenuItem disabled={empty} onSelect={() => run("copy")}>
          {t("复制")}
          <DropdownMenuShortcut>{mod}C</DropdownMenuShortcut>
        </DropdownMenuItem>
        <DropdownMenuItem
          onSelect={() => {
            editor.view.focus();
            void pasteFromClipboard(editor.view, images);
          }}
        >
          {t("粘贴")}
          <DropdownMenuShortcut>{mod}V</DropdownMenuShortcut>
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
