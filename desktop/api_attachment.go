package main

import (
	"bytes"
	"context"
	"encoding/base64"
	"fmt"
	"io"
	"mime"
	"net/http"
	"os"
	"path/filepath"
	"strconv"
	"strings"

	"github.com/woodchen-ink/czlmail/desktop/internal/imgcache"
)

// 附件: 预览、保存、上传。

// BlobPath 是界面预览附件的本地路径,
// 形如 /czl-blob?account=c&blob=xxx&type=image/png。
const BlobPath = "/czl-blob"

// maxPreviewBytes 限制经预览路径读取的大小。更大的附件只能保存到本地查看。
const maxPreviewBytes = 25 << 20

// previewableTypes 是允许在应用内联显示的类型。
//
// 这是安全边界而不是功能清单: 预览路径与应用同源, 一个按 text/html 或
// image/svg+xml 内联返回的附件可以执行脚本, 进而调用暴露给前端的全部 Go 绑定 ——
// 包括发信与删信。因此只放行不会执行代码的类型, 其余一律按下载处理。
//
// PDF 不在其中: WebView2 的 PDF 查看器加载不了 AssetServer 提供的资源, 交给系统程序打开。
var previewableTypes = map[string]bool{
	"image/png":  true,
	"image/jpeg": true,
	"image/gif":  true,
	"image/webp": true,
	"image/bmp":  true,
	"text/plain": true,
}

func normalizeType(t string) string {
	t = strings.ToLower(strings.TrimSpace(t))
	if i := strings.Index(t, ";"); i >= 0 {
		t = strings.TrimSpace(t[:i])
	}
	return t
}

// serveBlob 处理预览请求。
func (a *App) serveBlob(w http.ResponseWriter, r *http.Request) {
	q := r.URL.Query()
	accountID, blobID := q.Get("account"), q.Get("blob")
	contentType := normalizeType(q.Get("type"))

	if accountID == "" || blobID == "" {
		http.NotFound(w, r)
		return
	}

	// 图片(正文里的 cid 内嵌图片、附件缩略图)走磁盘缓存, 再打开邮件不重新下载。.eml 的部件本来就在内存里。
	if strings.HasPrefix(contentType, "image/") && previewableTypes[contentType] {
		data, err := a.previewImage(r.Context(), accountID, blobID)
		if err != nil {
			http.Error(w, "download failed", http.StatusBadGateway)
			return
		}
		// 类型以内容为准: 有的发件方把正文图片标成 application/octet-stream,
		// 界面只能按文件名猜成图片。猜错了(内容不是图片)就不当图片返回。
		// ImageType 只认位图格式 (声明为空时不认 SVG), 不会放出能执行脚本的类型。
		sniffed := imgcache.ImageType(data, "")
		if sniffed == "" {
			http.Error(w, "not an image", http.StatusUnsupportedMediaType)
			return
		}
		h := w.Header()
		h.Set("X-Content-Type-Options", "nosniff")
		h.Set("Cache-Control", noStore)
		h.Set("Content-Type", sniffed)
		h.Set("Content-Security-Policy", "sandbox; default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'")
		w.Write(data)
		return
	}

	rc, err := a.openBlob(accountID, blobID)
	if err != nil {
		http.Error(w, "download failed", http.StatusBadGateway)
		return
	}
	defer rc.Close()

	h := w.Header()
	// 不许浏览器按内容嗅探出另一种类型, 否则一个声称是 text/plain 的 HTML 仍会被渲染。
	h.Set("X-Content-Type-Options", "nosniff")
	h.Set("Cache-Control", noStore)

	if !previewableTypes[contentType] {
		h.Set("Content-Type", "application/octet-stream")
		h.Set("Content-Disposition", "attachment")
	} else {
		h.Set("Content-Type", contentType)
		// sandbox 让被直接打开的响应处于无脚本、无同源的环境。
		h.Set("Content-Security-Policy", "sandbox; default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'")
	}

	if _, err := io.Copy(w, io.LimitReader(rc, maxPreviewBytes)); err != nil {
		a.log.Warn("serve blob", "err", err)
	}
}

// previewImage 读要按图片预览的部件: 服务器上的 blob 走磁盘缓存, .eml 的部件在内存里直接读。
func (a *App) previewImage(ctx context.Context, accountID, blobID string) ([]byte, error) {
	if !isEmlID(blobID) {
		return a.cachedBlob(ctx, accountID, blobID)
	}
	rc, err := a.openBlob(accountID, blobID)
	if err != nil {
		return nil, err
	}
	defer rc.Close()
	return io.ReadAll(io.LimitReader(rc, maxPreviewBytes))
}

// SaveAttachment 把附件保存到用户选择的位置。返回保存路径, 用户取消时返回空串。
func (a *App) SaveAttachment(accountID, blobID, name string) (string, error) {
	if !isEmlID(blobID) {
		if _, err := a.syncerFor(accountID); err != nil {
			return "", err
		}
	}

	path, err := a.saveFileDialog(fileDialog{
		Title:           a.t("保存附件"),
		DefaultFilename: safeFilename(name),
	})
	if err != nil {
		return "", fmt.Errorf("2070 open save dialog: %w", err)
	}
	if path == "" {
		return "", nil
	}

	rc, err := a.openBlob(accountID, blobID)
	if err != nil {
		return "", err
	}
	defer rc.Close()

	// 先写临时文件再改名: 下载中途断网时不留下一个看起来完整、实际被截断的文件。
	tmp := path + ".part"
	f, err := os.Create(tmp)
	if err != nil {
		return "", fmt.Errorf("2071 create file: %w", err)
	}
	if _, err := io.Copy(f, rc); err != nil {
		f.Close()
		os.Remove(tmp)
		return "", fmt.Errorf("2072 download attachment: %w", err)
	}
	if err := f.Close(); err != nil {
		os.Remove(tmp)
		return "", fmt.Errorf("2071 write file: %w", err)
	}
	if err := os.Rename(tmp, path); err != nil {
		os.Remove(tmp)
		return "", fmt.Errorf("2071 finalize file: %w", err)
	}
	return path, nil
}

// UploadedAttachment 是已上传到服务器、可被邮件引用的附件。
type UploadedAttachment struct {
	BlobID string `json:"blobId"`
	Type   string `json:"type"`
	Name   string `json:"name"`
	Size   int64  `json:"size"`
}

// AddAttachments 让用户选择文件并上传, 返回可附加到邮件的引用。
//
// 超过服务器上传上限的文件在本地就拒绝, 不去撞服务器 —— 上传几十 MB
// 之后才被告知超限, 等待时间全浪费了。
func (a *App) AddAttachments(accountID string) ([]UploadedAttachment, error) {
	paths, err := a.openFilesDialog(fileDialog{Title: a.t("添加附件")})
	if err != nil {
		return nil, fmt.Errorf("2073 open file dialog: %w", err)
	}
	return a.AttachPaths(accountID, paths)
}

// AttachPaths 上传本地文件作为附件, 供从资源管理器拖进写信窗口时使用。目录会被跳过。
func (a *App) AttachPaths(accountID string, paths []string) ([]UploadedAttachment, error) {
	s, err := a.syncerFor(accountID)
	if err != nil {
		return nil, err
	}

	limit := s.MaxUploadBytes()
	out := make([]UploadedAttachment, 0, len(paths))
	for _, path := range paths {
		info, err := os.Stat(path)
		if err != nil {
			return out, fmt.Errorf("2074 read %s: %w", filepath.Base(path), err)
		}
		if info.IsDir() {
			continue
		}
		if limit > 0 && info.Size() > limit {
			return out, fmt.Errorf("2075 %s is %s, exceeds server limit of %s",
				filepath.Base(path), humanSize(info.Size()), humanSize(limit))
		}

		f, err := os.Open(path)
		if err != nil {
			return out, fmt.Errorf("2074 open %s: %w", filepath.Base(path), err)
		}
		blobID, serverType, size, err := s.UploadBlobType(a.ctx, accountID, attachmentType(path, ""), f)
		f.Close()
		if err != nil {
			return out, err
		}

		out = append(out, UploadedAttachment{
			BlobID: blobID,
			Type:   attachmentType(path, serverType),
			Name:   filepath.Base(path),
			Size:   size,
		})
	}
	return out, nil
}

// inlineImageTypes 是写信正文里可以内嵌的图片类型 (粘贴的截图、复制的图片)。
var inlineImageTypes = map[string]bool{
	"image/png":  true,
	"image/jpeg": true,
	"image/gif":  true,
	"image/webp": true,
	"image/bmp":  true,
}

// UploadInlineImage 上传正文里粘贴的图片 (base64), 发信时作为 cid: 引用的内嵌部件随信发出。
// data: 地址的图片多数客户端 (Gmail、Outlook) 不显示, 内嵌部件则与 Outlook 自己发出的一样。
func (a *App) UploadInlineImage(accountID, name, contentType, dataBase64 string) (UploadedAttachment, error) {
	contentType = normalizeType(contentType)
	if !inlineImageTypes[contentType] {
		return UploadedAttachment{}, fmt.Errorf("2074 unsupported image type %q", contentType)
	}
	data, err := base64.StdEncoding.DecodeString(dataBase64)
	if err != nil {
		return UploadedAttachment{}, fmt.Errorf("2074 decode image %s: %w", name, err)
	}
	s, err := a.syncerFor(accountID)
	if err != nil {
		return UploadedAttachment{}, err
	}
	if limit := s.MaxUploadBytes(); limit > 0 && int64(len(data)) > limit {
		return UploadedAttachment{}, fmt.Errorf("2075 %s is %s, exceeds server limit of %s",
			name, humanSize(int64(len(data))), humanSize(limit))
	}
	blobID, _, size, err := s.UploadBlobType(a.ctx, accountID, contentType, bytes.NewReader(data))
	if err != nil {
		return UploadedAttachment{}, err
	}
	return UploadedAttachment{BlobID: blobID, Type: contentType, Name: name, Size: size}, nil
}

// attachmentType 优先按扩展名定类型。服务器通常只能回 application/octet-stream,
// 收件人的客户端据此无法预览, 甚至不知道该用什么程序打开。
func attachmentType(path, serverType string) string {
	if t := mime.TypeByExtension(strings.ToLower(filepath.Ext(path))); t != "" {
		return normalizeType(t)
	}
	if serverType != "" {
		return normalizeType(serverType)
	}
	return "application/octet-stream"
}

func humanSize(n int64) string {
	const mb = 1 << 20
	if n >= mb {
		return strconv.FormatFloat(float64(n)/mb, 'f', 1, 64) + " MB"
	}
	return strconv.FormatInt(n/1024, 10) + " KB"
}
