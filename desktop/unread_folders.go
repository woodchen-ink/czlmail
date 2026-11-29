package main

import (
	"encoding/json"
	"slices"
	"strings"

	"github.com/woodchen-ink/czlmail/desktop/internal/store"
)

// 「未读」视图看哪些文件夹: 默认是 unreadSkipKinds 以外的全部 (收件箱、归档与自建文件夹),
// 用户可以逐个文件夹改 —— 去掉归档或只存通知的自建文件夹, 或者反过来把某个默认不算的文件夹加进来。
// 只记与默认不同的文件夹, 新出现的文件夹照默认处理。按本机账号 id 记, 属于这台设备 (同「并入全部账号」)。
// 筛选文件夹的默认范围 (smartScopeDefault, 「同未读」) 跟着同一个选择。

// settingUnreadFolders 存 UnreadFolders (JSON)。
const settingUnreadFolders = "unreadFolders"

// UnreadFolders 是与默认不同的文件夹, 每项是 unreadFolderKey(账号, 文件夹)。
type UnreadFolders struct {
	// Include 是默认不算、但要算进「未读」的文件夹。
	Include []string `json:"include"`
	// Exclude 是默认算、但不要算进「未读」的文件夹。
	Exclude []string `json:"exclude"`
}

// unreadFolderKey 是一个文件夹在 UnreadFolders 里的写法: 本机账号 id + "/" + 文件夹 id。
// JMAP 的 id 与登录前缀里都没有 "/"。
func unreadFolderKey(accountID, mailboxID string) string {
	return accountID + "/" + mailboxID
}

// unreadByDefault 报告这一类文件夹默认是否算进「未读」。
func unreadByDefault(kind string) bool {
	return !slices.Contains(unreadSkipKinds, kind)
}

// has 报告账号里的这个文件夹是否算进「未读」。
func (u UnreadFolders) has(accountID string, b store.Mailbox) bool {
	key := unreadFolderKey(accountID, b.ID)
	if unreadByDefault(b.Kind) {
		return !slices.Contains(u.Exclude, key)
	}
	return slices.Contains(u.Include, key)
}

// normalizeUnreadFolders 去掉空项与重复, 排好序; 同时出现在两边的以去掉为准。
func normalizeUnreadFolders(u UnreadFolders) UnreadFolders {
	clean := func(list []string) []string {
		out := []string{}
		for _, k := range list {
			k = strings.TrimSpace(k)
			acc, box, ok := strings.Cut(k, "/")
			if !ok || acc == "" || box == "" || slices.Contains(out, k) {
				continue
			}
			out = append(out, k)
		}
		slices.Sort(out)
		return out
	}
	u.Exclude = clean(u.Exclude)
	u.Include = slices.DeleteFunc(clean(u.Include), func(k string) bool { return slices.Contains(u.Exclude, k) })
	return u
}

// unreadFolders 读设置, 读不到或格式不对时是默认 (什么都不改)。
func (a *App) unreadFolders(st *store.Store) UnreadFolders {
	var u UnreadFolders
	if v, err := st.StringSetting(a.ctx, settingUnreadFolders); err == nil && v != "" {
		_ = json.Unmarshal([]byte(v), &u)
	}
	return normalizeUnreadFolders(u)
}

// pruneUnreadFolders 去掉已经不存在的账号与文件夹 (文件夹被删、共享被撤销), 否则设置里的「去掉 N 个」一直算着它们。
// 账号还没有文件夹 (没同步完) 时保留它的条目; 读不了缓存时原样返回。
func (a *App) pruneUnreadFolders(st *store.Store, u UnreadFolders) UnreadFolders {
	accounts, err := st.Accounts(a.ctx)
	if err != nil {
		return u
	}
	boxes := map[string]map[string]bool{}
	for _, acc := range accounts {
		list, err := st.Mailboxes(a.ctx, acc.ID)
		if err != nil {
			return u
		}
		ids := map[string]bool{}
		for _, b := range list {
			ids[b.ID] = true
		}
		boxes[acc.ID] = ids
	}
	gone := func(k string) bool {
		acc, box, _ := strings.Cut(k, "/")
		ids, ok := boxes[acc]
		return !ok || (len(ids) > 0 && !ids[box])
	}
	u.Include = slices.DeleteFunc(u.Include, gone)
	u.Exclude = slices.DeleteFunc(u.Exclude, gone)
	return u
}

// GetUnreadFolders 返回「未读」里与默认不同、而且还存在的文件夹。
func (a *App) GetUnreadFolders() (UnreadFolders, error) {
	st, err := a.currentStore()
	if err != nil {
		return UnreadFolders{Include: []string{}, Exclude: []string{}}, err
	}
	return a.pruneUnreadFolders(st, a.unreadFolders(st)), nil
}

// SetUnreadFolders 保存「未读」里与默认不同的文件夹; 两边都空即恢复默认。
// 「未读」列表、侧栏的未读数与默认范围的筛选文件夹随 settings:changed 重读。
func (a *App) SetUnreadFolders(u UnreadFolders) error {
	st, err := a.currentStore()
	if err != nil {
		return err
	}
	u = a.pruneUnreadFolders(st, normalizeUnreadFolders(u))
	raw := ""
	if len(u.Include) > 0 || len(u.Exclude) > 0 {
		b, _ := json.Marshal(u)
		raw = string(b)
	}
	if err := st.SetStringSetting(a.ctx, settingUnreadFolders, raw); err != nil {
		return err
	}
	a.emit(EventSettingsChanged)
	return nil
}

// forgetUnreadFolders 去掉 owned 认领的账号的文件夹 (退出某个登录时), 没有变化时不写。
func (a *App) forgetUnreadFolders(st *store.Store, owned func(accountID string) bool) error {
	u := a.unreadFolders(st)
	drop := func(k string) bool {
		acc, _, _ := strings.Cut(k, "/")
		return owned(acc)
	}
	include := slices.DeleteFunc(slices.Clone(u.Include), drop)
	exclude := slices.DeleteFunc(slices.Clone(u.Exclude), drop)
	if len(include) == len(u.Include) && len(exclude) == len(u.Exclude) {
		return nil
	}
	raw := ""
	if len(include) > 0 || len(exclude) > 0 {
		b, _ := json.Marshal(UnreadFolders{Include: include, Exclude: exclude})
		raw = string(b)
	}
	return st.SetStringSetting(a.ctx, settingUnreadFolders, raw)
}
