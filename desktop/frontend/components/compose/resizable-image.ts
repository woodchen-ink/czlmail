import Image, { type ImageOptions } from "@tiptap/extension-image";
import { getRenderedAttributes, ResizableNodeView, type NodeViewRenderer } from "@tiptap/react";

export interface ResizableImageOptions extends ImageOptions {
  /**
   * 显示用的图片地址。文档里 (以及发出去的 HTML 里) 保留原来的 src, 比如内嵌图片的 cid:,
   * 编辑器里显示时换成能加载的本地地址。
   */
  resolveSrc?: (src: string) => string;
}

/**
 * 正文里的图片: 选中后四个角出现拖拽点, 拖动按原比例缩放 (与 Outlook 相同)。
 *
 * 缩放结果写进图片节点的 width / height, 发出去的 HTML 里就是 <img width height>,
 * 收件人看到的大小与写信时一致。拖拽的上限是正文区域的宽度, 图片不会被拉出编辑器。
 *
 * 节点视图照 @tiptap/extension-image 的可缩放视图写, 多了两点: 显示地址经 resolveSrc 转换,
 * 撤销时尺寸跟着节点属性还原。
 */
export const ResizableImage = Image.extend<ResizableImageOptions>({
  addOptions() {
    return {
      ...this.parent!(),
      inline: true,
      allowBase64: true,
      resolveSrc: undefined,
    };
  },

  addNodeView(): NodeViewRenderer {
    const { resolveSrc } = this.options;
    const name = this.name;
    return ({ node, getPos, editor, HTMLAttributes }) => {
      const el = document.createElement("img");
      const apply = (attrs: Record<string, unknown>) => {
        for (const [key, value] of Object.entries(attrs)) {
          if (key === "src" || key === "width" || key === "height") continue;
          if (value == null) el.removeAttribute(key);
          else el.setAttribute(key, String(value));
        }
        const src = typeof attrs.src === "string" ? attrs.src : "";
        const shown = src && resolveSrc ? resolveSrc(src) : src;
        if (!shown) el.removeAttribute("src");
        else if (el.getAttribute("src") !== shown) el.src = shown;
        // 高度由 CSS 按比例算 (globals.css), 这里只管宽度; 撤销缩放时回到原来的宽度。
        el.style.width = attrs.width ? `${attrs.width}px` : "";
      };
      apply(HTMLAttributes);
      let previous = { ...HTMLAttributes };

      const view = new ResizableNodeView({
        element: el,
        editor,
        node,
        getPos,
        onResize: (width) => {
          el.style.width = `${width}px`;
        },
        onCommit: (width, height) => {
          const pos = getPos();
          if (pos === undefined) return;
          // 写入新尺寸会把节点选区映射成光标, 拖拽点随之消失; 像 Outlook 一样写完后图片仍保持选中。
          editor.chain().setNodeSelection(pos).updateAttributes(name, { width, height }).setNodeSelection(pos).run();
        },
        onUpdate: (updated) => {
          if (updated.type !== node.type) return false;
          const attrs = getRenderedAttributes(
            updated,
            editor.extensionManager.attributes.filter((a) => a.type === updated.type.name),
          );
          for (const key of Object.keys(previous)) if (!(key in attrs)) el.removeAttribute(key);
          apply(attrs);
          previous = attrs;
          return true;
        },
        options: {
          directions: ["top-left", "top-right", "bottom-left", "bottom-right"],
          min: { width: 16, height: 16 },
          preserveAspectRatio: true,
        },
      });

      // 每次开始拖之前按当前正文宽度定上限: 窗口和写信面板的宽度随时会变。
      // 捕获阶段先于拖拽点自己的 mousedown, 它读取 maxSize 时已经是新值。
      view.wrapper.addEventListener(
        "mousedown",
        (e) => {
          if (!(e.target instanceof HTMLElement) || !e.target.dataset.resizeHandle) return;
          const width = contentWidth(editor.view.dom as HTMLElement);
          view.maxSize = width > 0 ? { width } : undefined;
        },
        true,
      );
      return view;
    };
  },
});

/** 编辑器内容区的宽度 (去掉左右内边距)。 */
function contentWidth(el: HTMLElement): number {
  const style = getComputedStyle(el);
  return Math.floor(el.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight));
}

/**
 * 剪贴板或拖进来的图片文件读成 data: 地址插入正文。写信面板随后把它上传成内嵌部件 (inline-images.ts)。
 *
 * 高分屏上截图的像素比屏幕上看到的多 (125% 缩放时 1.25 倍), 按屏幕上的大小插入, 与 Outlook 一致;
 * 原图像素不变, 收件人放大看仍然清楚。
 */
export async function insertImageFiles(editor: { view: import("@tiptap/pm/view").EditorView }, files: File[]) {
  const ratio = window.devicePixelRatio || 1;
  for (const file of files) {
    const src = await readAsDataUrl(file);
    const size = await naturalSize(src);
    const attrs: Record<string, unknown> = { src };
    if (size && ratio > 1) {
      attrs.width = Math.round(size.width / ratio);
      attrs.height = Math.round(size.height / ratio);
    }
    const { view } = editor;
    const type = view.state.schema.nodes.image;
    if (!type) return;
    view.dispatch(view.state.tr.replaceSelectionWith(type.create(attrs)).scrollIntoView());
  }
}

/** 剪贴板里的图片文件; 同时带着有文字的 HTML (从 Word、网页复制的一段内容) 时按 HTML 粘贴。 */
export function pastedImageFiles(data: DataTransfer | null): File[] {
  if (!data) return [];
  const files = Array.from(data.files).filter((f) => f.type.startsWith("image/"));
  if (files.length === 0) return [];
  return htmlHasText(data.getData("text/html")) ? [] : files;
}

/** 剪贴板里的 HTML 是否带文字 (不只是一张图)。 */
export function htmlHasText(html: string): boolean {
  return !!html && !!new DOMParser().parseFromString(html, "text/html").body.textContent?.trim();
}

function readAsDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
}

function naturalSize(src: string): Promise<{ width: number; height: number } | null> {
  return new Promise((resolve) => {
    const img = new window.Image();
    img.onload = () => resolve(img.naturalWidth > 0 ? { width: img.naturalWidth, height: img.naturalHeight } : null);
    img.onerror = () => resolve(null);
    img.src = src;
  });
}
