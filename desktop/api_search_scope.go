package main

import (
	"context"
	"slices"
	"strings"
	"sync"

	"github.com/woodchen-ink/czlmail/desktop/internal/store"
)

// 搜索范围, 同 Outlook 搜索框左边的下拉: 当前文件夹、当前文件夹及其子文件夹、当前邮箱 (账号)、全部邮箱。
// 界面默认「当前邮箱」, 与没有这个选项之前的行为一致。
const (
	searchScopeFolder     = "folder"
	searchScopeSubfolders = "subfolders"
	searchScopeAccount    = "account"
	searchScopeAll        = "all"
)

// SearchScope 是选的范围与界面当前所在的位置。
type SearchScope struct {
	// Kind 是 folder / subfolders / account / all; 认不出的按 all。
	Kind string `json:"kind"`
	// View 是统一视图 (同 ListUnified 的 view), 在某个账号的文件夹里时为空。
	View      string `json:"view"`
	AccountID string `json:"accountId"`
	MailboxID string `json:"mailboxId"`
}

// searchTarget 是一个账号里要搜的部分。
type searchTarget struct {
	accountID string
	// boxes 为空表示整个账号。
	boxes []store.MailboxRef
	// filter 是统一视图自带的条件 (「未读」、筛选文件夹), 只在本地缓存里查得了。
	filter store.EmailFilter
}

// localOnly 表示只搜本地缓存: 带条件的视图与它的列表一样只看本地, 服务端按文件夹搜出来的邮件不一定满足条件。
func (t searchTarget) localOnly() bool {
	f := t.filter
	return f.Unread || f.Flag != "" || len(f.Keywords) > 0 || f.Attachment || f.From != ""
}

// SearchEmailsScoped 在本地缓存里按搜索范围检索, 界面先用它立即出结果。
func (a *App) SearchEmailsScoped(scope SearchScope, query string, limit int) ([]store.EmailSummary, error) {
	return a.searchScoped(scope, query, limit, false)
}

// SearchEmailsScopedOnServer 同 SearchEmailsScoped, 再让服务端在同样的范围里全文检索, 补上不在缓存里的邮件。
func (a *App) SearchEmailsScopedOnServer(scope SearchScope, query string, limit int) ([]store.EmailSummary, error) {
	return a.searchScoped(scope, query, limit, true)
}

func (a *App) searchScoped(scope SearchScope, query string, limit int, server bool) ([]store.EmailSummary, error) {
	st, err := a.currentStore()
	if err != nil {
		return nil, err
	}
	if limit <= 0 || limit > 200 {
		limit = 50
	}
	query = strings.TrimSpace(query)
	if query == "" {
		return nil, nil
	}
	targets, err := a.searchTargets(st, scope)
	if err != nil {
		return nil, err
	}
	// 各账号并行; 单个账号失败只记日志, 一个共享邮箱出错不该让整个搜索没有结果。
	results := make([][]store.EmailSummary, len(targets))
	var wg sync.WaitGroup
	for i, t := range targets {
		wg.Go(func() {
			list, err := a.searchTarget(st, t, query, limit, server)
			if err != nil {
				a.log.Warn("scoped search", "account", t.accountID, "err", err)
				return
			}
			results[i] = list
		})
	}
	wg.Wait()
	merged := slices.Concat(results...)
	slices.SortStableFunc(merged, func(x, y store.EmailSummary) int { return y.ReceivedAt.Compare(x.ReceivedAt) })
	if len(merged) > limit {
		merged = merged[:limit]
	}
	return merged, nil
}

// searchTarget 检索一个账号里的范围; server 为真时合并服务端的结果。
func (a *App) searchTarget(st *store.Store, t searchTarget, query string, limit int, server bool) ([]store.EmailSummary, error) {
	if len(t.boxes) == 0 {
		if server {
			return a.searchAccountOnServer(st, t.accountID, query, limit)
		}
		list, err := st.SearchEmails(a.ctx, t.accountID, query, limit)
		if err != nil {
			return nil, err
		}
		return list, st.FillMailboxIDs(a.ctx, t.accountID, list)
	}

	var remote []string
	if server && !t.localOnly() {
		if s, err := a.syncerFor(t.accountID); err == nil {
			ids := make([]string, len(t.boxes))
			for i, b := range t.boxes {
				ids[i] = b.MailboxID
			}
			ctx, cancel := context.WithTimeout(a.ctx, fillPageTimeout)
			remote, err = s.SearchServerIn(ctx, t.accountID, query, ids, limit)
			cancel()
			if err != nil {
				a.log.Warn("scoped server search", "account", t.accountID, "err", err)
			}
		}
	}
	local, err := st.SearchEmailsIn(a.ctx, t.boxes, t.filter, query, limit)
	if err != nil {
		return nil, err
	}
	seen := make(map[string]bool, len(local))
	for _, e := range local {
		seen[e.ID] = true
	}
	var extra []string
	for _, id := range remote {
		if !seen[id] {
			extra = append(extra, id)
		}
	}
	more, err := st.EmailsByIDs(a.ctx, t.accountID, extra)
	if err != nil {
		return nil, err
	}
	list := append(local, more...)
	slices.SortStableFunc(list, func(x, y store.EmailSummary) int { return y.ReceivedAt.Compare(x.ReceivedAt) })
	if len(list) > limit {
		list = list[:limit]
	}
	return list, st.FillMailboxIDs(a.ctx, t.accountID, list)
}

// searchTargets 把搜索范围换算成各账号里要搜的部分。
//
// 统一视图里没有「当前邮箱」, 这时「当前邮箱」按全部邮箱搜; 侧栏里按账号展开的行 ("unread@s2~a") 算那个账号。
// 统一视图的「当前文件夹」是视图里各账号的那些文件夹 (如各账号的收件箱), 「未读」与筛选文件夹还带着视图的条件。
func (a *App) searchTargets(st *store.Store, sc SearchScope) ([]searchTarget, error) {
	view, only := splitViewAccount(sc.View)
	switch sc.Kind {
	case searchScopeFolder, searchScopeSubfolders:
		var refs []store.MailboxRef
		var filter store.EmailFilter
		subfolders := sc.Kind == searchScopeSubfolders
		switch {
		case view == "":
			if sc.AccountID == "" || sc.MailboxID == "" {
				return a.searchTargets(st, SearchScope{Kind: searchScopeAccount, AccountID: sc.AccountID})
			}
			refs = []store.MailboxRef{{AccountID: sc.AccountID, MailboxID: sc.MailboxID}}
		case strings.HasPrefix(view, smartViewPrefix):
			f, err := a.smartFolderByID(st, strings.TrimPrefix(view, smartViewPrefix))
			if err != nil {
				return nil, err
			}
			snap, err := a.loadSmartMailboxes(st)
			if err != nil {
				return nil, err
			}
			// 筛选文件夹自己定了在哪些文件夹里找, 不再往下展开子文件夹。
			refs, filter = smartFolderQuery(snap, f, only)
			subfolders = false
		default:
			boxes, err := a.unifiedMailboxes(st, view)
			if err != nil {
				return nil, err
			}
			if only != "" {
				boxes = slices.DeleteFunc(boxes, func(b store.MailboxRef) bool { return b.AccountID != only })
			}
			refs = boxes
			filter.Unread = view == unifiedUnread
		}
		if subfolders {
			var err error
			if refs, err = a.withSubfolders(st, refs); err != nil {
				return nil, err
			}
		}
		return groupSearchTargets(refs, filter), nil

	case searchScopeAccount:
		switch {
		case view == "" && sc.AccountID != "":
			return []searchTarget{{accountID: sc.AccountID}}, nil
		case only != "":
			return []searchTarget{{accountID: only}}, nil
		}
	}

	accounts, err := st.Accounts(a.ctx)
	if err != nil {
		return nil, err
	}
	out := make([]searchTarget, len(accounts))
	for i, acc := range accounts {
		out[i] = searchTarget{accountID: acc.ID}
	}
	return out, nil
}

// groupSearchTargets 把文件夹按账号分组, 账号的顺序同 refs 里第一次出现的顺序。
func groupSearchTargets(refs []store.MailboxRef, filter store.EmailFilter) []searchTarget {
	var out []searchTarget
	index := map[string]int{}
	for _, r := range refs {
		i, ok := index[r.AccountID]
		if !ok {
			i = len(out)
			index[r.AccountID] = i
			out = append(out, searchTarget{accountID: r.AccountID, filter: filter})
		}
		out[i].boxes = append(out[i].boxes, r)
	}
	return out
}

// withSubfolders 在 refs 之外加上它们各自的全部子文件夹 (逐层往下), 去重, 先后顺序不变。
func (a *App) withSubfolders(st *store.Store, refs []store.MailboxRef) ([]store.MailboxRef, error) {
	children := map[string]map[string][]string{}
	seen := map[store.MailboxRef]bool{}
	var out []store.MailboxRef
	for _, r := range refs {
		kids, ok := children[r.AccountID]
		if !ok {
			boxes, err := st.Mailboxes(a.ctx, r.AccountID)
			if err != nil {
				return nil, err
			}
			kids = map[string][]string{}
			for _, b := range boxes {
				if b.ParentID != "" {
					kids[b.ParentID] = append(kids[b.ParentID], b.ID)
				}
			}
			children[r.AccountID] = kids
		}
		queue := []string{r.MailboxID}
		for len(queue) > 0 {
			id := queue[0]
			queue = queue[1:]
			ref := store.MailboxRef{AccountID: r.AccountID, MailboxID: id}
			if seen[ref] {
				continue
			}
			seen[ref] = true
			out = append(out, ref)
			queue = append(queue, kids[id]...)
		}
	}
	return out, nil
}
