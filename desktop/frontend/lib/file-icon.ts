import {
  CalendarDays,
  File,
  FileArchive,
  FileChartPie,
  FileCode,
  FileImage,
  FileKey,
  FileMusic,
  FilePlay,
  FileSpreadsheet,
  FileText,
  FileUser,
  Mail,
  type LucideIcon,
} from "lucide-react";

/**
 * 附件与文件的类型图标: 附件栏、列表行的附件名标签、写信时的附件、文件模块共用,
 * 同一种文件在哪里都是同一个图标和颜色。
 *
 * 只用 Lucide 图标加颜色区分 (不用 Office 等商标图标)。上色的只有最常要找的五类 (PDF、文档、表格、
 * 演示、图片), 颜色是 globals.css 里的 --file-* (取自日历与账号共用的低饱和色系, 暗色主题随之切换);
 * 其余类型靠图标形状区分, 沿用 text-muted-foreground。
 */
export type FileKind =
  | "pdf"
  | "word"
  | "spreadsheet"
  | "presentation"
  | "image"
  | "video"
  | "audio"
  | "archive"
  | "email"
  | "calendar"
  | "contact"
  | "key"
  | "code"
  | "text"
  | "other";

const KINDS: Record<FileKind, { icon: LucideIcon; className: string }> = {
  pdf: { icon: FileText, className: "text-file-pdf" },
  word: { icon: FileText, className: "text-file-word" },
  spreadsheet: { icon: FileSpreadsheet, className: "text-file-sheet" },
  presentation: { icon: FileChartPie, className: "text-file-slides" },
  image: { icon: FileImage, className: "text-file-image" },
  video: { icon: FilePlay, className: "text-muted-foreground" },
  audio: { icon: FileMusic, className: "text-muted-foreground" },
  archive: { icon: FileArchive, className: "text-muted-foreground" },
  email: { icon: Mail, className: "text-muted-foreground" },
  calendar: { icon: CalendarDays, className: "text-muted-foreground" },
  contact: { icon: FileUser, className: "text-muted-foreground" },
  key: { icon: FileKey, className: "text-muted-foreground" },
  code: { icon: FileCode, className: "text-muted-foreground" },
  text: { icon: FileText, className: "text-muted-foreground" },
  other: { icon: File, className: "text-muted-foreground" },
};

const BY_EXT: Record<string, FileKind> = {};
function add(kind: FileKind, exts: string) {
  for (const e of exts.split(" ")) BY_EXT[e] = kind;
}
add("pdf", "pdf ofd");
add("word", "doc docx docm dot dotx dotm odt ott rtf pages wps");
add("spreadsheet", "xls xlsx xlsm xlsb xlt xltx xltm ods ots csv tsv numbers et");
add("presentation", "ppt pptx pptm pps ppsx pot potx odp otp key dps");
add("image", "png jpg jpeg jfif gif webp heic heif avif bmp svg tif tiff ico");
add("video", "mp4 m4v mov avi mkv webm wmv mpg mpeg 3gp");
add("audio", "mp3 m4a aac wav flac ogg oga opus wma amr");
add("archive", "zip rar 7z tar gz tgz bz2 tbz2 xz txz zst cab iso");
add("email", "eml msg");
add("calendar", "ics ical vcs");
add("contact", "vcf vcard");
add("key", "p7s p7m p7c pem cer crt der p12 pfx asc sig gpg pgp");
add("code", "json xml html htm css js ts py sh ps1 bat cmd sql yaml yml");
add("text", "txt md log");

/** 按扩展名判断, 认不出再看 MIME 类型 (有些客户端发来的附件类型全是 application/octet-stream)。 */
export function fileKind(name: string | undefined, type?: string): FileKind {
  const n = (name ?? "").toLowerCase();
  const dot = n.lastIndexOf(".");
  const ext = dot >= 0 ? n.slice(dot + 1) : "";
  const byExt = BY_EXT[ext];
  if (byExt) return byExt;

  const t = (type ?? "").toLowerCase();
  if (!t) return "other";
  if (t === "application/pdf") return "pdf";
  if (t.startsWith("image/")) return "image";
  if (t.startsWith("video/")) return "video";
  if (t.startsWith("audio/")) return "audio";
  if (t === "message/rfc822" || t === "application/vnd.ms-outlook") return "email";
  if (t === "text/calendar") return "calendar";
  if (t === "text/vcard" || t === "text/x-vcard") return "contact";
  if (/spreadsheet|excel|csv/.test(t)) return "spreadsheet";
  if (/presentation|powerpoint/.test(t)) return "presentation";
  if (/wordprocessing|msword|opendocument\.text|rtf/.test(t)) return "word";
  if (/zip|rar|7z|tar|gzip|compressed/.test(t)) return "archive";
  if (/pkcs|pgp|x509/.test(t)) return "key";
  if (/json|xml|html|javascript/.test(t)) return "code";
  if (t.startsWith("text/")) return "text";
  return "other";
}

/** 文件类型的图标与颜色类名。 */
export function fileIcon(name: string | undefined, type?: string): { icon: LucideIcon; className: string } {
  return KINDS[fileKind(name, type)];
}
