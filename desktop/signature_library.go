package main

import (
	"cmp"
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"

	"github.com/woodchen-ink/czlmail/desktop/internal/store"
)

// 「我的签名」: 自己的签名库, 写信时按这一封选用 (例如对外不带私人电话的版本), 不改发件身份上的签名。
//
// 跨设备同步与模板相同, 存成个人网盘的 CZL Mail/signatures.json (读写见 drive_sync.go), 逐条"最后修改者胜",
// 删除留墓碑。本机与标签一样每条一行 app_settings (signature:<id>), 值是 {name, html} 的 JSON, 空值是墓碑,
// 不用为它建表。签名里的图片多是 data: URI, 单个签名限制在 maxLibrarySignatureBytes 以内, 免得同步文件过大。

const (
	signaturesFileName = "signatures.json"
	signaturesFileType = "czlmail-signatures"

	// librarySignaturePrefix 是本机 app_settings 里签名的键前缀, 后接签名 id。
	librarySignaturePrefix = "signature:"

	maxLibrarySignatureBytes = 256 << 10
	maxLibrarySignatureName  = 64
)

// LibrarySignature 是签名库里的一个签名; HTML 已由界面清洗过 (sanitizeInline)。
type LibrarySignature struct {
	ID   string `json:"id"`
	Name string `json:"name"`
	HTML string `json:"html"`
}

type librarySignatureValue struct {
	Name string `json:"name"`
	HTML string `json:"html"`
}

func normalizeSignatureName(name string) string {
	name = strings.Join(strings.Fields(name), " ")
	if r := []rune(name); len(r) > maxLibrarySignatureName {
		name = string(r[:maxLibrarySignatureName])
	}
	return name
}

func encodeSignatureValue(v librarySignatureValue) string {
	if v.Name == "" && v.HTML == "" {
		return ""
	}
	b, _ := json.Marshal(v)
	return string(b)
}

func decodeSignatureValue(s string) librarySignatureValue {
	var v librarySignatureValue
	if s != "" {
		_ = json.Unmarshal([]byte(s), &v)
	}
	v.Name = normalizeSignatureName(v.Name)
	return v
}

// ListLibrarySignatures 列出签名库, 按名字排序。
func (a *App) ListLibrarySignatures() ([]LibrarySignature, error) {
	st, err := a.currentStore()
	if err != nil {
		return nil, err
	}
	rows, err := st.TimedSettingsWithPrefix(a.ctx, librarySignaturePrefix)
	if err != nil {
		return nil, err
	}
	return librarySignatureList(rows), nil
}

func librarySignatureList(rows map[string]store.TimedSetting) []LibrarySignature {
	out := []LibrarySignature{}
	for id, row := range rows {
		v := decodeSignatureValue(row.Value)
		if v.Name == "" && v.HTML == "" {
			continue
		}
		out = append(out, LibrarySignature{ID: id, Name: v.Name, HTML: v.HTML})
	}
	slices.SortFunc(out, func(x, y LibrarySignature) int {
		return cmp.Or(strings.Compare(strings.ToLower(x.Name), strings.ToLower(y.Name)), strings.Compare(x.ID, y.ID))
	})
	return out
}

// SaveLibrarySignature 新建 (ID 为空) 或修改签名库里的一个签名, 返回保存后的签名。
func (a *App) SaveLibrarySignature(sig LibrarySignature) (LibrarySignature, error) {
	st, err := a.currentStore()
	if err != nil {
		return LibrarySignature{}, err
	}
	v := librarySignatureValue{Name: normalizeSignatureName(sig.Name), HTML: strings.TrimSpace(sig.HTML)}
	if v.Name == "" {
		return LibrarySignature{}, errors.New("2178 signature name is empty")
	}
	if len(v.HTML) > maxLibrarySignatureBytes {
		return LibrarySignature{}, fmt.Errorf("2177 signature is larger than %d KB", maxLibrarySignatureBytes>>10)
	}
	id := strings.TrimSpace(sig.ID)
	if id == "" {
		if id, err = newID(); err != nil {
			return LibrarySignature{}, err
		}
	}
	if err := a.putLibrarySignature(st, id, encodeSignatureValue(v)); err != nil {
		return LibrarySignature{}, err
	}
	return LibrarySignature{ID: id, Name: v.Name, HTML: v.HTML}, nil
}

// DeleteLibrarySignature 删除签名库里的一个签名 (留墓碑, 别的设备同步时也删掉)。
func (a *App) DeleteLibrarySignature(id string) error {
	st, err := a.currentStore()
	if err != nil {
		return err
	}
	return a.putLibrarySignature(st, strings.TrimSpace(id), "")
}

func (a *App) putLibrarySignature(st *store.Store, id, value string) error {
	if id == "" {
		return errors.New("2178 signature id is empty")
	}
	key := librarySignaturePrefix + id
	cur, err := st.StringSetting(a.ctx, key)
	switch {
	case err != nil && !errors.Is(err, store.ErrNotFound):
		return err
	case err == nil && cur == value, errors.Is(err, store.ErrNotFound) && value == "":
		return nil
	}
	if err := st.SetStringSetting(a.ctx, key, value); err != nil {
		return err
	}
	a.emit(EventSettingsChanged)
	a.syncSignaturesSoon()
	return nil
}

type signaturesFile struct {
	Version    int                      `json:"version"`
	Type       string                   `json:"type"`
	ExportedAt string                   `json:"exportedAt"`
	Signatures map[string]signatureFile `json:"signatures"`
}

// signatureFile 是文件里的一个签名, 键是签名 id; deletedAt 不为空是墓碑 (名字与内容都空)。
type signatureFile struct {
	Name      string `json:"name,omitempty"`
	HTML      string `json:"html,omitempty"`
	UpdatedAt string `json:"updatedAt"`
	DeletedAt string `json:"deletedAt,omitempty"`
}

// syncSignaturesSoon 在后台同步签名库, 失败只记日志。
func (a *App) syncSignaturesSoon() {
	go func() {
		if err := a.SyncSignatures(); errors.Is(err, errNoDriveSync) {
			a.log.Debug("sync signatures skipped", "err", err)
		} else if err != nil {
			a.log.Warn("sync signatures", "err", err)
		}
	}()
}

// SyncSignatures 立即与个人网盘里的 signatures.json 合并。
func (a *App) SyncSignatures() error { return retryDriveSync(a.syncSignaturesOnce) }

func (a *App) syncSignaturesOnce() error {
	driveSyncMu.Lock()
	defer driveSyncMu.Unlock()

	st, err := a.currentStore()
	if err != nil {
		return err
	}
	ctx, cancel := context.WithTimeout(a.ctx, time.Minute)
	defer cancel()

	file, data, err := a.openDriveSyncFile(ctx, signaturesFileName)
	if err != nil {
		return err
	}
	remote := map[string]store.TimedSetting{}
	if data != nil {
		var f signaturesFile
		if err := json.Unmarshal(data, &f); err != nil || f.Type != signaturesFileType {
			return fmt.Errorf("2169 %s/%s is not a signatures file", driveSyncFolder, signaturesFileName)
		}
		remote = signaturesFromFile(f)
	}

	local, err := st.TimedSettingsWithPrefix(ctx, librarySignaturePrefix)
	if err != nil {
		return err
	}
	// 过期的墓碑 (90 天, 同模板) 不参与合并, 也不再写进文件; 本机那一行留着无妨 (与标签相同)。
	dropped := dropExpiredSignatureTombstones(local, remote, time.Now())
	merged, changes, remoteChanged := mergeTimed(local, remote, nil)
	remoteChanged = remoteChanged || dropped
	if len(changes) > 0 {
		if err := st.WithTx(ctx, func(tx *sql.Tx) error {
			for id, v := range changes {
				if err := store.PutTimedSetting(ctx, tx, librarySignaturePrefix+id, v); err != nil {
					return err
				}
			}
			return nil
		}); err != nil {
			return err
		}
		a.emit(EventSettingsChanged)
	}

	if !remoteChanged && file.exists() {
		return nil
	}
	body, err := json.MarshalIndent(signaturesToFile(merged, time.Now()), "", "  ")
	if err != nil {
		return err
	}
	return file.write(ctx, body)
}

// dropExpiredSignatureTombstones 从两边去掉过期的墓碑, 返回文件里是否有被去掉的 (要重写文件)。
func dropExpiredSignatureTombstones(local, remote map[string]store.TimedSetting, now time.Time) bool {
	cutoff := now.Add(-tombstoneTTL).Unix()
	expired := func(v store.TimedSetting) bool { return v.Value == "" && v.UpdatedAt < cutoff }
	for id, v := range local {
		if expired(v) {
			delete(local, id)
		}
	}
	dropped := false
	for id, v := range remote {
		if expired(v) {
			delete(remote, id)
			dropped = true
		}
	}
	return dropped
}

func signaturesFromFile(f signaturesFile) map[string]store.TimedSetting {
	out := make(map[string]store.TimedSetting, len(f.Signatures))
	for id, e := range f.Signatures {
		if id == "" {
			continue
		}
		if e.DeletedAt != "" {
			out[id] = store.TimedSetting{UpdatedAt: max(parseISO(e.UpdatedAt), parseISO(e.DeletedAt))}
			continue
		}
		out[id] = store.TimedSetting{
			Value:     encodeSignatureValue(librarySignatureValue{Name: normalizeSignatureName(e.Name), HTML: e.HTML}),
			UpdatedAt: parseISO(e.UpdatedAt),
		}
	}
	return out
}

func signaturesToFile(merged map[string]store.TimedSetting, now time.Time) signaturesFile {
	out := signaturesFile{
		Version: 1, Type: signaturesFileType, ExportedAt: now.UTC().Format(time.RFC3339),
		Signatures: make(map[string]signatureFile, len(merged)),
	}
	for id, v := range merged {
		if v.Value == "" {
			at := isoTime(v.UpdatedAt)
			out.Signatures[id] = signatureFile{UpdatedAt: at, DeletedAt: at}
			continue
		}
		d := decodeSignatureValue(v.Value)
		out.Signatures[id] = signatureFile{Name: d.Name, HTML: d.HTML, UpdatedAt: isoTime(v.UpdatedAt)}
	}
	return out
}
