package main

import (
	"context"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/woodchen-ink/czlmail/desktop/internal/store"
	"github.com/woodchen-ink/czlmail/desktop/internal/syncer"
)

// 搜索范围, 即搜索面板里的「搜索范围」: 当前文件夹、当前文件夹及其子文件夹、当前邮箱 (账号)、
// 除垃圾邮件与已删除外的全部文件夹、全部邮箱。界面默认是「除垃圾邮件与已删除外」(同 smartScopeAll):
// 搜索结果不该被垃圾邮件与删掉的邮件占满。
const (
	searchScopeFolder     = "folder"
	searchScopeSubfolders = "subfolders"
	searchScopeAccount    = "account"
	searchScopeNoJunk     = "nojunk"
	searchScopeAll        = "all"
)

// SearchScope 是一次搜索的范围与条件: 选的范围、界面当前所在的位置, 以及搜索面板上的条件。
// 条件的零值不筛选; 没有文字也没有条件时不搜索。
type SearchScope struct {
	// Kind 是 folder / subfolders / account / nojunk / all; 认不出的按 all。
	Kind string `json:"kind"`
	// View 是统一视图 (同 ListUnified 的 view), 在某个账号的文件夹里时为空。
	View      string `json:"view"`
	AccountID string `json:"accountId"`
	MailboxID string `json:"mailboxId"`

	// From / To / Subject 是发件人、收件人 (含抄送)、主题里要包含的文字, Body 是正文里要包含的字词。
	From    string `json:"from"`
	To      string `json:"to"`
	Subject string `json:"subject"`
	Body    string `json:"body"`
	// After / Before 是收件日期 (本机时区的 YYYY-MM-DD) 的起止, 两头都含; 空串不限。
	After  string `json:"after"`
	Before string `json:"before"`
	// MinSize / MaxSize 是邮件大小 (字节) 的下限与上限, 0 不限。
	MinSize int64 `json:"minSize"`
	MaxSize int64 `json:"maxSize"`
	// Unread / Read / Flagged / Attachment 是面板上的快速筛选: 未读、已读、星标 (待办模式下是旗标)、有附件。
	Unread     bool `json:"unread"`
	Read       bool `json:"read"`
	Flagged    bool `json:"flagged"`
	Attachment bool `json:"attachment"`
	// NotKeywords 是「无标签」: 界面传入全部标签的关键字, 邮件一个都不能有。
	NotKeywords []string `json:"notKeywords"`
}

// searchConditions 是面板条件对应的本地与服务端条件; after / before 已换成时间。
type searchConditions struct {
	local store.EmailFilter
	// server 是几组条件, 满足任意一组即可: 「收件人」含抄送, 而服务端的 to 与 cc 是两个条件。
	server []syncer.EmailFilter
	any    bool
}

// conditions 换算面板条件; text 是搜索框里的文字, 只进服务端条件 (本地经 store.SearchText)。
func (sc SearchScope) conditions(text string) searchConditions {
	day := func(s string) time.Time {
		t, err := time.ParseInLocation(time.DateOnly, strings.TrimSpace(s), time.Local)
		if err != nil {
			return time.Time{}
		}
		return t
	}
	after := day(sc.After)
	// 截止日当天也算: 上限取第二天零点。
	before := day(sc.Before)
	if !before.IsZero() {
		before = before.AddDate(0, 0, 1)
	}
	var notKeywords []string
	for _, kw := range sc.NotKeywords {
		if kw = strings.TrimSpace(kw); kw != "" {
			notKeywords = append(notKeywords, kw)
		}
	}
	c := searchConditions{
		local: store.EmailFilter{
			Unread: sc.Unread, Read: sc.Read, Attachment: sc.Attachment,
			From: sc.From, To: sc.To, Subject: sc.Subject,
			After: after, Before: before, MinSize: max(sc.MinSize, 0), MaxSize: max(sc.MaxSize, 0),
			NotKeywords: notKeywords,
		},
	}
	if sc.Flagged {
		c.local.Flag = "flagged"
	}
	f := syncer.EmailFilter{
		Text: strings.TrimSpace(text), From: strings.TrimSpace(sc.From), To: strings.TrimSpace(sc.To),
		Subject: strings.TrimSpace(sc.Subject), Body: strings.TrimSpace(sc.Body), After: after, Before: before,
		Unread: sc.Unread, Read: sc.Read, Flagged: sc.Flagged, HasAttachment: sc.Attachment,
		MinSize: max(sc.MinSize, 0), MaxSize: max(sc.MaxSize, 0), NotKeywords: notKeywords,
	}
	c.any = f.Text != "" || f.From != "" || f.To != "" || f.Subject != "" || f.Body != "" ||
		!after.IsZero() || !before.IsZero() || f.MinSize > 0 || f.MaxSize > 0 ||
		f.Unread || f.Read || f.Flagged || f.HasAttachment || len(notKeywords) > 0
	c.server = []syncer.EmailFilter{f}
	if f.To != "" {
		cc := f
		cc.To, cc.CC = "", f.To
		c.server = append(c.server, cc)
	}
	return c
}

// searchTarget 是一个账号里要搜的部分。
type searchTarget struct {
	accountID string
	// boxes 为空表示整个账号。
	boxes []store.MailboxRef
	// notOnlyIn 是「除垃圾邮件与已删除外」排除的文件夹: 服务端用一个条件排除, 不必逐个查 boxes。
	notOnlyIn []string
	// filter 是统一视图自带的条件 (「未读」、筛选文件夹), 只在本地缓存里查得了。
	filter store.EmailFilter
}

// localOnly 表示只搜本地缓存: 带条件的视图与它的列表一样只看本地。
func (t searchTarget) localOnly() bool {
	f := t.filter
	return f.Unread || f.Flag != "" || len(f.Keywords) > 0 || f.Attachment || f.From != ""
}

// SearchEmailsScoped 在本地缓存里按范围与条件检索, 界面先用它立即出结果。
func (a *App) SearchEmailsScoped(scope SearchScope, query string, limit int) ([]store.EmailSummary, error) {
	return a.searchScoped(scope, query, limit, false)
}

// SearchEmailsScopedOnServer 同 SearchEmailsScoped, 再让服务端在同样的范围里按同样的条件检索, 补上不在缓存里的邮件。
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
	cond := scope.conditions(query)
	// 没有文字也没有条件就是不搜索; 只有条件 (如「这个文件夹里有附件的未读」) 时按条件列出。
	if !cond.any {
		return nil, nil
	}
	text := store.SearchText{Text: query, Body: scope.Body}
	targets, err := a.searchTargets(st, scope)
	if err != nil {
		return nil, err
	}
	// 各账号并行; 单个账号失败只记日志, 一个共享邮箱出错不该让整个搜索没有结果。
	results := make([][]store.EmailSummary, len(targets))
	var wg sync.WaitGroup
	for i, t := range targets {
		wg.Go(func() {
			list, err := a.searchTarget(st, t, text, cond, limit, server)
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
func (a *App) searchTarget(
	st *store.Store, t searchTarget, text store.SearchText, cond searchConditions, limit int, server bool,
) ([]store.EmailSummary, error) {
	// 视图自带的条件与面板的条件同时满足。
	filters := []store.EmailFilter{t.filter, cond.local}

	var remote []string
	if server && !t.localOnly() {
		if s, err := a.syncerFor(t.accountID); err == nil {
			var ids []string
			queries := slices.Clone(cond.server)
			if len(t.notOnlyIn) > 0 {
				for i := range queries {
					queries[i].NotOnlyIn = t.notOnlyIn
				}
			} else {
				for _, b := range t.boxes {
					ids = append(ids, b.MailboxID)
				}
			}
			ctx, cancel := context.WithTimeout(a.ctx, fillPageTimeout)
			remote, err = s.SearchServer(ctx, t.accountID, queries, ids, limit)
			cancel()
			if err != nil {
				a.log.Warn("scoped server search", "account", t.accountID, "err", err)
			}
		}
	}
	local, err := st.SearchFiltered(a.ctx, t.accountID, t.boxes, filters, text, limit)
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
	// 服务端命中的再按本地的状态与文件夹过一遍: 刚在本机标为已读、移走的不该再冒出来。
	// 文字条件以服务器为准: 正文多半不在本地, 本地的子串匹配也不认非英文字母的大小写与变音符号 (Привет / привет、Novák / novak)。
	state := cond.local
	state.From, state.To, state.Subject = "", "", ""
	more, err := st.FilterEmailIDs(a.ctx, t.accountID, extra, t.boxes, []store.EmailFilter{state})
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
// 「除垃圾邮件与已删除外」按「当前邮箱」的账号 (统一视图里是全部账号) 去掉这两类文件夹;
// 正打开着其中一类时那一类不去掉: 在「已删除」里搜索, 要找的多半就是删掉的邮件。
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

	case searchScopeAccount, searchScopeNoJunk:
		var accounts []string
		switch {
		case view == "" && sc.AccountID != "":
			accounts = []string{sc.AccountID}
		case only != "":
			accounts = []string{only}
		}
		if sc.Kind == searchScopeAccount {
			if len(accounts) > 0 {
				return []searchTarget{{accountID: accounts[0]}}, nil
			}
			break
		}
		if len(accounts) == 0 {
			all, err := st.Accounts(a.ctx)
			if err != nil {
				return nil, err
			}
			for _, acc := range all {
				accounts = append(accounts, acc.ID)
			}
		}
		var out []searchTarget
		for _, acc := range accounts {
			boxes, err := st.Mailboxes(a.ctx, acc)
			if err != nil {
				return nil, err
			}
			open := view
			if view == "" {
				if i := slices.IndexFunc(boxes, func(b store.Mailbox) bool { return b.ID == sc.MailboxID }); i >= 0 {
					open = boxes[i].Kind
				}
			}
			t := searchTarget{accountID: acc}
			for _, b := range boxes {
				if (b.Kind == store.KindJunk || b.Kind == store.KindTrash) && b.Kind != open {
					t.notOnlyIn = append(t.notOnlyIn, b.ID)
				} else {
					t.boxes = append(t.boxes, store.MailboxRef{AccountID: acc, MailboxID: b.ID})
				}
			}
			// 没有要去掉的文件夹时就是整个账号; 只剩要去掉的文件夹时没有可搜的。
			if len(t.notOnlyIn) == 0 {
				t.boxes = nil
			} else if len(t.boxes) == 0 {
				continue
			}
			out = append(out, t)
		}
		return out, nil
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
