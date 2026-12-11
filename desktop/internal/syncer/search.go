package syncer

import (
	"context"
	"time"

	"git.sr.ht/~rockorager/go-jmap"
	"git.sr.ht/~rockorager/go-jmap/mail/email"
)

// SearchServer 交给服务端做全文检索(Email/query 的 text 条件), 覆盖整个账号的全部文件夹。
//
// 本地缓存只有首次引导的最近一批与翻过的页, 归档里的旧邮件多半不在本地, 只搜本地就会搜不到;
// 服务端还能命中没拉过正文的邮件。命中而本地没有的邮件把元数据补进缓存(不拉正文),
// 返回 id 按收件时间倒序。与翻页补取一样不写 state、不拿同步锁。
func (s *Syncer) SearchServer(ctx context.Context, accountID, text string, limit int) ([]string, error) {
	return s.QueryServer(ctx, accountID, EmailFilter{Text: text}, limit)
}

// SearchServerIn 按条件查询服务端, 只在这些文件夹里找 (搜索范围「当前文件夹」「含子文件夹」); 为空时在整个账号里找。
// 语义同 QueryServer: 命中而本地没有的补元数据进缓存, 返回命中的 id (去重, 顺序不保证, 调用方按本地的收件时间重排)。
//
// 每个文件夹各发一个 Email/query (同一个请求里), 不用 OR 组合条件: 网关后面的 Exchange、Gmail 未必支持 FilterOperator,
// inMailbox 是都支持的。f.MailboxID 不用。
func (s *Syncer) SearchServerIn(ctx context.Context, accountID string, f EmailFilter, mailboxIDs []string, limit int) ([]string, error) {
	if len(mailboxIDs) == 0 {
		return s.QueryServer(ctx, accountID, f, limit)
	}
	req := &jmap.Request{Context: ctx}
	for _, box := range mailboxIDs {
		g := f
		g.MailboxID = box
		req.Invoke(&email.Query{
			Account: s.server(accountID),
			Filter:  g.condition(),
			Sort:    []*email.SortComparator{{Property: "receivedAt", IsAscending: false}},
			Limit:   uint64(limit),
		})
	}
	resp, err := s.do(req)
	if err != nil {
		return nil, err
	}
	seen := map[jmap.ID]bool{}
	var ids []jmap.ID
	for _, inv := range resp.Responses {
		q, ok := inv.Args.(*email.QueryResponse)
		if !ok {
			return nil, &Error{Code: CodeUnhandled, Msg: "unexpected response to Email/query"}
		}
		for _, id := range q.IDs {
			if !seen[id] {
				seen[id] = true
				ids = append(ids, id)
			}
		}
	}
	if _, err := s.cacheMissing(ctx, accountID, ids); err != nil {
		return nil, err
	}
	return idsToStrings(ids), nil
}

// EmailFilter 是服务端 Email/query 的条件子集, 各项之间为"且"。零值字段不参与过滤。
type EmailFilter struct {
	Text      string
	From      string
	To        string
	Subject   string
	MailboxID string
	After     time.Time
	Before    time.Time
	// Unread / Flagged / HasAttachment 为真时才过滤, 不能表达"必须没有"。
	Unread        bool
	Flagged       bool
	HasAttachment bool
	// Keyword 是必须有的关键字 (标签、$completed 等); 与 Flagged 同时给时以 Flagged 为准。
	Keyword string
	// Read 只要已读 ($seen); 与 Keyword、Flagged 同时给时让位于它们 (条件里只能有一个 hasKeyword), 调用方在本地再筛。
	Read bool
	// Body 是正文里要包含的文字。
	Body string
	// MinSize / MaxSize 是邮件大小 (字节) 的下限与上限, 0 不限。
	MinSize int64
	MaxSize int64
}

// Empty 表示没有任何条件, 这时查询等于列出整个账号, 调用方应拒绝。
func (f EmailFilter) Empty() bool {
	return f == EmailFilter{}
}

// QueryServer 按条件查询服务端, 语义同 SearchServer: 命中而本地没有的补元数据进缓存, 返回 id 按收件时间倒序。
func (s *Syncer) QueryServer(ctx context.Context, accountID string, f EmailFilter, limit int) ([]string, error) {
	ids, _, err := s.queryServer(ctx, accountID, f, limit)
	return ids, err
}

// FillFromServer 同 QueryServer, 只为把本地缺的邮件补进缓存, 返回补进了几封。
func (s *Syncer) FillFromServer(ctx context.Context, accountID string, f EmailFilter, limit int) (int, error) {
	_, added, err := s.queryServer(ctx, accountID, f, limit)
	return added, err
}

// condition 是 f 对应的 Email/query 条件。
func (f EmailFilter) condition() *email.FilterCondition {
	cond := &email.FilterCondition{
		Text: f.Text, From: f.From, To: f.To, Subject: f.Subject, Body: f.Body,
		InMailbox: jmap.ID(f.MailboxID), HasAttachment: f.HasAttachment,
	}
	if !f.After.IsZero() {
		cond.After = &f.After
	}
	if !f.Before.IsZero() {
		cond.Before = &f.Before
	}
	if f.MinSize > 0 {
		cond.MinSize = uint64(f.MinSize)
	}
	if f.MaxSize > 0 {
		cond.MaxSize = uint64(f.MaxSize)
	}
	if f.Unread {
		cond.NotKeyword = "$seen"
	}
	if f.Read {
		cond.HasKeyword = "$seen"
	}
	if f.Keyword != "" {
		cond.HasKeyword = f.Keyword
	}
	if f.Flagged {
		cond.HasKeyword = "$flagged"
	}
	return cond
}

func (s *Syncer) queryServer(ctx context.Context, accountID string, f EmailFilter, limit int) ([]string, int, error) {
	req := &jmap.Request{Context: ctx}
	req.Invoke(&email.Query{
		Account: s.server(accountID),
		Filter:  f.condition(),
		Sort:    []*email.SortComparator{{Property: "receivedAt", IsAscending: false}},
		Limit:   uint64(limit),
	})

	resp, err := s.do(req)
	if err != nil {
		return nil, 0, err
	}
	q, ok := resp.Responses[0].Args.(*email.QueryResponse)
	if !ok {
		return nil, 0, &Error{Code: CodeUnhandled, Msg: "unexpected response to Email/query"}
	}
	added, err := s.cacheMissing(ctx, accountID, q.IDs)
	if err != nil {
		return nil, 0, err
	}
	return idsToStrings(q.IDs), added, nil
}
