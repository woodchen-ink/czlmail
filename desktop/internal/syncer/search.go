package syncer

import (
	"context"
	"reflect"
	"slices"
	"time"

	"git.sr.ht/~rockorager/go-jmap"
	"git.sr.ht/~rockorager/go-jmap/mail/email"
)

// SearchServer 按条件查询服务端, 只在 mailboxIDs 这些文件夹里找; 为空时在整个账号里找。
//
// 本地缓存只有首次引导的最近一批与翻过的页, 归档里的旧邮件多半不在本地, 只搜本地就会搜不到;
// 服务端还能命中没拉过正文的邮件。语义同 QueryServer: 命中而本地没有的补元数据进缓存 (不写 state、不拿同步锁),
// 返回命中的 id (去重, 顺序不保证, 调用方按本地的收件时间重排)。
//
// filters 是几组条件, 满足任意一组即可 (如「收件人或抄送」)。每组条件在每个文件夹里各发一个 Email/query,
// 不用 OR 组合条件: 网关后面的 Exchange、Gmail 未必支持, inMailbox 是都支持的。
// 一个请求放不下时 (服务器的 maxCallsInRequest) 分成几个请求。
func (s *Syncer) SearchServer(ctx context.Context, accountID string, filters []EmailFilter, mailboxIDs []string, limit int) ([]string, error) {
	var queries []EmailFilter
	for _, f := range filters {
		if len(mailboxIDs) == 0 {
			queries = append(queries, f)
		}
		for _, box := range mailboxIDs {
			f.MailboxID = box
			queries = append(queries, f)
		}
	}
	seen := map[jmap.ID]bool{}
	var ids []jmap.ID
	for chunk := range slices.Chunk(queries, max(s.maxCallsInRequest, 1)) {
		req := &jmap.Request{Context: ctx}
		for _, f := range chunk {
			req.Invoke(&email.Query{
				Account: s.server(accountID),
				Filter:  f.filter(),
				Sort:    []*email.SortComparator{{Property: "receivedAt", IsAscending: false}},
				Limit:   uint64(limit),
			})
		}
		resp, err := s.do(req)
		if err != nil {
			return nil, err
		}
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
	// Read 只要已读 ($seen)。
	Read bool
	// NotKeywords 里的关键字一个都不能有。
	NotKeywords []string
	// NotOnlyIn 排除只在这些文件夹里的邮件 (如垃圾邮件与已删除)。
	NotOnlyIn []string
	// CC 是抄送 (名字或地址) 里要包含的文字。
	CC string
	// Body 是正文里要包含的文字。
	Body string
	// MinSize / MaxSize 是邮件大小 (字节) 的下限与上限, 0 不限。
	MinSize int64
	MaxSize int64
}

// Empty 表示没有任何条件, 这时查询等于列出整个账号, 调用方应拒绝。
func (f EmailFilter) Empty() bool {
	return reflect.DeepEqual(f, EmailFilter{})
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
		Text: f.Text, From: f.From, To: f.To, Cc: f.CC, Subject: f.Subject, Body: f.Body,
		InMailbox: jmap.ID(f.MailboxID), HasAttachment: f.HasAttachment,
	}
	for _, id := range f.NotOnlyIn {
		cond.InMailboxOtherThan = append(cond.InMailboxOtherThan, jmap.ID(id))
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

// filter 是完整的条件。一个 FilterCondition 里 hasKeyword、notKeyword 各只能有一个, 放不下的用 AND 接在后面;
// 放得下时不用 AND, 少依赖服务器对组合条件的支持。
func (f EmailFilter) filter() email.Filter {
	cond := f.condition()
	and := []email.Filter{cond}
	if f.Read && cond.HasKeyword != "$seen" {
		and = append(and, &email.FilterCondition{HasKeyword: "$seen"})
	}
	for _, kw := range f.NotKeywords {
		if cond.NotKeyword == "" {
			cond.NotKeyword = kw
			continue
		}
		and = append(and, &email.FilterCondition{NotKeyword: kw})
	}
	if len(and) == 1 {
		return cond
	}
	return &email.FilterOperator{Operator: jmap.OperatorAND, Conditions: and}
}

func (s *Syncer) queryServer(ctx context.Context, accountID string, f EmailFilter, limit int) ([]string, int, error) {
	req := &jmap.Request{Context: ctx}
	req.Invoke(&email.Query{
		Account: s.server(accountID),
		Filter:  f.filter(),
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
