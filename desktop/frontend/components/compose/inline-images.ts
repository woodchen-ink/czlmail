"use client";

import { useCallback, useEffect, useRef, useState } from "react";
import type { Editor } from "@tiptap/react";
import { toast } from "sonner";

import { api, blobUrl, errorMessage } from "@/lib/api";
import { t } from "@/lib/i18n";
import type { InlinePart } from "@/components/compose/compose-pane";

/**
 * 正文里的图片作为内嵌部件 (cid:) 发出, 与 Outlook 相同。
 *
 * 粘贴的截图、复制的图片先以 data: 地址插进编辑器 (立即可见), 随后在后台上传到发件账号,
 * 编辑器里的地址换成 cid:, 部件加进 inlineParts, 发信与存草稿时随信带上。data: 地址的图片
 * 多数客户端 (Gmail、Outlook) 不显示, 所以不直接发出去。
 *
 * 编辑器文档里存的是 cid:, 显示时由 resolveSrc 换成本地地址: 刚粘贴的用原来的 data: (不必再下载),
 * 其余 (续编草稿里的) 用部件的 blob 预览地址。上传进行中 embedding 为真, 发送与换发件人要等它。
 */
export function useInlineImages({
  editor,
  html,
  sendAccount,
  inlineParts,
  setInlineParts,
}: {
  editor: Editor | null;
  html: string;
  sendAccount: string;
  inlineParts: InlinePart[];
  setInlineParts: (update: (prev: InlinePart[]) => InlinePart[]) => void;
}) {
  // cid → 粘贴时的 data: 地址。部件在存草稿时会换 blob, 显示仍用这份, 不受影响。
  const previews = useRef(new Map<string, string>());
  // 正在上传的 data: 地址 (或 cid), 同一张图只传一次。
  const started = useRef(new Set<string>());
  // 上传成功的 data: 地址 → cid。撤销粘贴再重做时, 历史里的节点带回的是 data: 地址, 照这里换回 cid:。
  const cidOf = useRef(new Map<string, string>());
  const [embedding, setEmbedding] = useState(0);
  const current = useRef({ sendAccount, inlineParts });
  useEffect(() => {
    current.current = { sendAccount, inlineParts };
  }, [sendAccount, inlineParts]);

  const resolveSrc = useCallback((src: string) => {
    if (!src.startsWith("cid:")) return src;
    const cid = src.slice(4);
    const local = previews.current.get(cid);
    if (local) return local;
    const part = current.current.inlineParts.find((p) => p.cid === cid);
    return part ? blobUrl(current.current.sendAccount, part) : src;
  }, []);

  const upload = useCallback(async (ed: Editor, dataUrl: string, cid: string, key = dataUrl) => {
    const parsed = parseDataUrl(dataUrl);
    if (!parsed) return;
    started.current.add(key);
    setEmbedding((n) => n + 1);
    try {
      const name = `image-${cid.slice(0, 8)}.${extension(parsed.type)}`;
      const up = await api.uploadInlineImage(current.current.sendAccount, name, parsed.type, parsed.base64);
      previews.current.set(cid, dataUrl);
      setInlineParts((prev) => [...prev.filter((p) => p.cid !== cid), { blobId: up.blobId, type: up.type, name: up.name, cid }]);
      if (key === dataUrl) {
        cidOf.current.set(dataUrl, cid);
        replaceSrc(ed, dataUrl, `cid:${cid}`);
      }
      // 重新上传的部件以后若再丢, 还可以再传; 失败的不重试, 免得每次改动都报一遍错。
      else started.current.delete(key);
    } catch (err) {
      // 上传不了 (断网、超过上限) 时图片保持 data: 地址, 照旧随正文发出。
      toast.error(t("图片没能嵌入正文：{0}", errorMessage(err)));
    } finally {
      setEmbedding((n) => n - 1);
    }
  }, [setInlineParts]);

  useEffect(() => {
    if (!editor) return;
    const pending = new Set<string>();
    const uploaded = new Set<string>();
    // 续编时撤销删除、或部件没随最近一次保存留下的 cid: 图片, 用粘贴时的原图重新上传, cid 不变。
    const lost = new Set<string>();
    const known = new Set(inlineParts.map((p) => p.cid));
    editor.state.doc.descendants((node) => {
      if (node.type.name !== "image") return;
      const src = typeof node.attrs.src === "string" ? node.attrs.src : "";
      if (cidOf.current.has(src)) uploaded.add(src);
      else if (parseDataUrl(src) && !started.current.has(src)) pending.add(src);
      if (src.startsWith("cid:")) {
        const cid = src.slice(4);
        if (!known.has(cid) && previews.current.has(cid) && !started.current.has(src)) lost.add(cid);
      }
    });
    for (const src of uploaded) replaceSrc(editor, src, `cid:${cidOf.current.get(src)}`);
    for (const src of pending) void upload(editor, src, newCid());
    for (const cid of lost) void upload(editor, previews.current.get(cid)!, cid, `cid:${cid}`);
    // html 不在函数体里用到, 但每次正文变化 (粘贴了新图片) 都要重新查一遍。
  }, [editor, html, inlineParts, upload]);

  /** 这个写信面板里粘贴、上传的图片 (原邮件、续编草稿带来的内嵌部件不算)。 */
  const isOwn = useCallback((cid: string) => previews.current.has(cid), []);

  return { resolveSrc, isOwn, embedding: embedding > 0 };
}

/** 把文档里所有 src 为 from 的图片换成 to; 不进撤销历史, 撤销时不会回到 data: 再传一遍。 */
function replaceSrc(editor: Editor, from: string, to: string) {
  if (editor.isDestroyed) return;
  const { tr } = editor.state;
  editor.state.doc.descendants((node, pos) => {
    if (node.type.name === "image" && node.attrs.src === from) {
      tr.setNodeMarkup(pos, undefined, { ...node.attrs, src: to });
    }
  });
  if (!tr.docChanged) return;
  tr.setMeta("addToHistory", false);
  editor.view.dispatch(tr);
}

const INLINE_TYPES = new Set(["image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp"]);

function parseDataUrl(src: string): { type: string; base64: string } | null {
  const m = /^data:(image\/[a-z0-9.+-]+);base64,([A-Za-z0-9+/=\s]+)$/i.exec(src);
  if (!m) return null;
  const type = m[1].toLowerCase();
  return INLINE_TYPES.has(type) ? { type, base64: m[2].replace(/\s+/g, "") } : null;
}

function extension(type: string): string {
  return { "image/jpeg": "jpg", "image/png": "png", "image/gif": "gif", "image/webp": "webp", "image/bmp": "bmp" }[type] ?? "png";
}

function newCid(): string {
  const rnd = crypto.getRandomValues(new Uint8Array(8));
  return `${Array.from(rnd, (b) => b.toString(16).padStart(2, "0")).join("")}@czlmail`;
}
