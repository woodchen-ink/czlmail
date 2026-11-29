package main

import (
	"context"
	"fmt"
	"slices"
	"strings"
	"sync"

	"github.com/woodchen-ink/czlmail/desktop/internal/store"
)

// 统一视图: 所有账号(个人 + 共享)的同类文件夹合成一个列表, 不用逐个点进共享邮箱查看。
// 设置里排除的账号 (settingUnifiedExcluded) 不进文件夹列表与「未读」; 统一搜索仍覆盖全部账号 ——
// 被排除的多是归档这类平时不看、要查时才搜的邮箱。
// view 是文件夹类别(inbox/drafts/...), unifiedUnread 表示各账号所有需要处理的未读,
// 或 "smart:" + id 表示一个筛选文件夹 (smart_folders.go)。
// 后面接 "@" + 本机账号 id 时只看那一个账号 (侧栏里「未读」与筛选文件夹按账号展开的行)。
const unifiedUnread = "unread"

// unifiedKinds 是可以合并查看的文件夹类别, 自建文件夹各账号互不对应, 不参与。
var unifiedKinds = []string{
	store.KindInbox, store.KindDrafts, store.KindScheduled, store.KindSent,
	store.KindArchive, store.KindJunk, store.KindTrash,
}

// unreadSkipKinds 里的未读不算待处理: 垃圾邮件与已删除不必看, 已发送与草稿的"未读"没有意义。
// 这是默认; 用户可以逐个文件夹改 (unread_folders.go)。
var unreadSkipKinds = []string{store.KindJunk, store.KindTrash, store.KindSent, store.KindDrafts, store.KindScheduled}

// ListUnified 分页列出统一视图里的邮件, 按收件时间倒序。
//
// 各账号的文件夹本地都可能只缓存了一部分。按文件夹视图的做法先让每个账号补齐自己的
// [offset, offset+limit) 页: 从第一页依次翻下来时, 每个账号的前 offset+limit 封都已在本地,
// 合并后的这一页只会取自这些邮件, 不会因为某个账号缓存得少而漏掉中间的邮件。
// 未读视图按账号让服务端按「这些文件夹里没有 $seen」补齐同一段 (fillUnreadPage), 否则大文件夹里窗口之外的旧未读
// 算进了角标 (服务端的 unreadEmails) 却不出现在列表里。
func (a *App) ListUnified(view string, limit, offset int) ([]store.EmailSummary, error) {
	st, err := a.currentStore()
	if err != nil {
		return nil, err
	}
	if limit <= 0 || limit > 200 {
		limit = 50
	}
	if offset < 0 {
		offset = 0
	}
	view, only := splitViewAccount(view)
	if id, ok := strings.CutPrefix(view, smartViewPrefix); ok {
		return a.listSmartFolder(st, id, only, limit, offset)
	}
	boxes, err := a.unifiedMailboxes(st, view)
	if err != nil {
		return nil, err
	}
	if only != "" {
		boxes = slices.DeleteFunc(boxes, func(b store.MailboxRef) bool { return b.AccountID != only })
	}
	var wg sync.WaitGroup
	if view == unifiedUnread {
		byAccount := map[string][]string{}
		for _, b := range boxes {
			byAccount[b.AccountID] = append(byAccount[b.AccountID], b.MailboxID)
		}
		for acc, ids := range byAccount {
			wg.Go(func() { a.fillUnreadPage(st, acc, ids, limit, offset) })
		}
	} else {
		for _, b := range boxes {
			wg.Go(func() { a.fillMailboxPage(st, b.AccountID, b.MailboxID, limit, offset) })
		}
	}
	wg.Wait()
	return st.EmailsInMailboxes(a.ctx, boxes, view == unifiedUnread, limit, offset)
}

// viewAccountSeparator 分隔统一视图与单个账号: "unread@s2~a" 是 s2~a 这个账号里的「未读」。
// JMAP 的 id 与登录前缀里都没有 "@"。
const viewAccountSeparator = "@"

// splitViewAccount 拆出统一视图与限定的本机账号 id (没有限定时为空)。
func splitViewAccount(view string) (base, account string) {
	base, account, _ = strings.Cut(view, viewAccountSeparator)
	return base, account
}

// unifiedMailboxes 找出各账号里属于该视图的文件夹。
func (a *App) unifiedMailboxes(st *store.Store, view string) ([]store.MailboxRef, error) {
	if view != unifiedUnread && !slices.Contains(unifiedKinds, view) {
		return nil, fmt.Errorf("2250 unknown unified view %q", view)
	}
	accounts, err := st.Accounts(a.ctx)
	if err != nil {
		return nil, err
	}
	excluded := a.accountListSetting(st, settingUnifiedExcluded)
	unread := a.unreadFolders(st)
	var out []store.MailboxRef
	for _, acc := range accounts {
		if slices.Contains(excluded, acc.ID) {
			continue
		}
		boxes, err := st.Mailboxes(a.ctx, acc.ID)
		if err != nil {
			return nil, err
		}
		for _, b := range boxes {
			match := b.Kind == view
			if view == unifiedUnread {
				match = unread.has(acc.ID, b)
			}
			if match {
				out = append(out, store.MailboxRef{AccountID: acc.ID, MailboxID: b.ID})
			}
		}
	}
	return out, nil
}

// SearchAllEmails 在全部账号的本地缓存里检索, 供统一视图的搜索框使用。
func (a *App) SearchAllEmails(query string, limit int) ([]store.EmailSummary, error) {
	return a.searchAllAccounts(query, limit, func(st *store.Store, acc string, limit int) ([]store.EmailSummary, error) {
		list, err := st.SearchEmails(a.ctx, acc, query, limit)
		if err != nil {
			return nil, err
		}
		return list, st.FillMailboxIDs(a.ctx, acc, list)
	})
}

// SearchAllEmailsOnServer 让每个账号的服务端各检索一遍, 与本地结果合并; 各账号并行。
func (a *App) SearchAllEmailsOnServer(query string, limit int) ([]store.EmailSummary, error) {
	query = strings.TrimSpace(query)
	if query == "" {
		return nil, nil
	}
	return a.searchAllAccounts(query, limit, func(st *store.Store, acc string, limit int) ([]store.EmailSummary, error) {
		return a.searchAccountOnServer(st, acc, query, limit)
	})
}

// searchAllAccounts 对每个账号执行 search, 合并后按时间倒序取前 limit 封。
// 单个账号失败只记日志: 一个共享邮箱出错不该让整个搜索没有结果。
func (a *App) searchAllAccounts(
	query string, limit int,
	search func(st *store.Store, acc string, limit int) ([]store.EmailSummary, error),
) ([]store.EmailSummary, error) {
	st, err := a.currentStore()
	if err != nil {
		return nil, err
	}
	if limit <= 0 || limit > 200 {
		limit = 50
	}
	accounts, err := st.Accounts(a.ctx)
	if err != nil {
		return nil, err
	}
	results := make([][]store.EmailSummary, len(accounts))
	var wg sync.WaitGroup
	for i, acc := range accounts {
		wg.Go(func() {
			list, err := search(st, acc.ID, limit)
			if err != nil {
				a.log.Warn("search account", "account", acc.ID, "err", err)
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

// fillUnreadPage 让服务端补齐一个账号「未读」的 [offset, offset+limit)。只问本地没缓存全、又有未读的文件夹:
// 缓存全了的文件夹里的未读本地都有, 都缓存全时不发请求。从第一页依次翻下来时, 这些文件夹的前 offset+limit 封未读都已在本地,
// 合并后的这一页不会漏。离线或超时退回本地结果。
func (a *App) fillUnreadPage(st *store.Store, accountID string, mailboxIDs []string, limit, offset int) {
	all, err := st.Mailboxes(a.ctx, accountID)
	if err != nil {
		return
	}
	unread := map[string]int64{}
	for _, b := range all {
		unread[b.ID] = b.UnreadEmails
	}
	var partial []string
	for _, id := range mailboxIDs {
		if unread[id] == 0 {
			continue
		}
		if local, total, err := st.MailboxCoverage(a.ctx, accountID, id); err == nil && local < total {
			partial = append(partial, id)
		}
	}
	if len(partial) == 0 {
		return
	}
	s, err := a.syncerFor(accountID)
	if err != nil {
		return
	}
	ctx, cancel := context.WithTimeout(a.ctx, fillPageTimeout)
	defer cancel()
	if err := s.FillUnreadPage(ctx, accountID, partial, offset, limit); err != nil {
		a.log.Warn("fill unread page", "account", accountID, "offset", offset, "err", err)
	}
}
