package store

import (
	"context"
	"strings"
)

// minSearchLength 是 trigram 分词器能处理的最短查询。
// 短于三个字符时 FTS5 直接返回空集, 此处改走前缀匹配, 免得用户以为搜索坏了。
const minSearchLength = 3

// SearchEmails 在本地缓存里做全文检索, 结果按收件时间倒序。
//
// 命中范围是主题、摘要与已缓存的正文。未拉取过正文的邮件只能靠主题与摘要命中 ——
// 这是按需拉正文的必然代价, 界面上不必解释, 但要知道搜不到不等于没有。
//
// 不按 bm25 相关度排: 邮件检索里相关度几乎没有意义(同一个单号在通知邮件里出现几次
// 纯属偶然), 而时间有 —— 用户搜一个单号是想看最新那封。超出 limit 时留最新的一批。
func (s *Store) SearchEmails(ctx context.Context, accountID, query string, limit int) ([]EmailSummary, error) {
	query = strings.TrimSpace(query)
	if query == "" {
		return nil, nil
	}

	if len([]rune(query)) < minSearchLength {
		return s.searchByPrefix(ctx, accountID, query, limit)
	}

	rows, err := s.rd.QueryContext(ctx, `
		SELECT `+summaryColumns+threadCountColumn+`
		FROM emails_fts f
		JOIN emails e ON e.rowid = f.rowid
		WHERE emails_fts MATCH ? AND e.account_id = ?
		ORDER BY e.received_at DESC
		LIMIT ?`,
		ftsQuote(query), accountID, limit)
	if err != nil {
		return nil, wrap(CodeQuery, "search emails", err)
	}
	defer rows.Close()

	return scanSummaries(rows)
}

// searchByPrefix 处理过短的查询, 只在主题与发件人上做子串匹配。
func (s *Store) searchByPrefix(ctx context.Context, accountID, query string, limit int) ([]EmailSummary, error) {
	pattern := "%" + escapeLike(query) + "%"

	rows, err := s.rd.QueryContext(ctx, `
		SELECT `+summaryColumns+threadCountColumn+`
		FROM emails e
		WHERE e.account_id = ?
		  AND (e.subject LIKE ? ESCAPE '\' OR e.from_json LIKE ? ESCAPE '\')
		ORDER BY e.received_at DESC
		LIMIT ?`,
		accountID, pattern, pattern, limit)
	if err != nil {
		return nil, wrap(CodeQuery, "search emails by prefix", err)
	}
	defer rows.Close()

	return scanSummaries(rows)
}

// SearchEmailsIn 同 SearchEmails, 只在 boxes 里、满足 f 的邮件中找 (界面上的搜索范围「当前文件夹」「含子文件夹」)。
// boxes 可以跨账号; 为空时没有结果。
func (s *Store) SearchEmailsIn(ctx context.Context, boxes []MailboxRef, f EmailFilter, query string, limit int) ([]EmailSummary, error) {
	if strings.TrimSpace(query) == "" || len(boxes) == 0 {
		return nil, nil
	}
	return s.SearchFiltered(ctx, "", boxes, f, SearchText{Text: query}, limit)
}

// SearchText 是搜索的文字: Text 是搜索框里的 (主题、摘要、正文), Body 是搜索面板的「包含字词」(摘要、正文)。
// 两者都可以为空, 这时只按条件列出。
type SearchText struct {
	Text string
	Body string
}

// SearchFiltered 在本地缓存里搜索满足 f 与 q 的邮件, 按收件时间倒序。
// boxes 不为空时只在这些文件夹里找 (可以跨账号), 否则在 accountID 整个账号里找; 两者都没有时没有结果。
//
// 文字按 SearchEmails 的规则: 三个字符以上走全文索引, 更短的在主题与发件人 (「包含字词」在摘要与正文) 上做子串匹配。
func (s *Store) SearchFiltered(
	ctx context.Context, accountID string, boxes []MailboxRef, f EmailFilter, q SearchText, limit int,
) ([]EmailSummary, error) {
	var where []string
	var args []any
	switch {
	case len(boxes) > 0:
		w, a := filterWhere(boxes, f)
		where, args = []string{w}, a
	case accountID != "":
		w, a := filterConds(f)
		where, args = append([]string{"e.account_id = ?"}, w...), append([]any{accountID}, a...)
	default:
		return nil, nil
	}

	var match []string
	if text := strings.TrimSpace(q.Text); text != "" {
		if len([]rune(text)) >= minSearchLength {
			match = append(match, ftsQuote(text))
		} else {
			pattern := "%" + escapeLike(text) + "%"
			where = append(where, `(e.subject LIKE ? ESCAPE '\' OR e.from_json LIKE ? ESCAPE '\')`)
			args = append(args, pattern, pattern)
		}
	}
	if body := strings.TrimSpace(q.Body); body != "" {
		if len([]rune(body)) >= minSearchLength {
			match = append(match, "{preview body_text} : "+ftsQuote(body))
		} else {
			pattern := "%" + escapeLike(body) + "%"
			where = append(where, `(e.preview LIKE ? ESCAPE '\' OR e.body_text LIKE ? ESCAPE '\')`)
			args = append(args, pattern, pattern)
		}
	}

	from := "FROM emails e"
	if len(match) > 0 {
		from = "FROM emails_fts f JOIN emails e ON e.rowid = f.rowid"
		where = append([]string{"emails_fts MATCH ?"}, where...)
		args = append([]any{strings.Join(match, " AND ")}, args...)
	}
	args = append(args, limit)
	rows, err := s.rd.QueryContext(ctx, `
		SELECT `+summaryColumns+threadCountColumn+`
		`+from+`
		WHERE `+strings.Join(where, "\n\t\t  AND ")+`
		ORDER BY e.received_at DESC
		LIMIT ?`, args...)
	if err != nil {
		return nil, wrap(CodeQuery, "search emails", err)
	}
	defer rows.Close()
	return scanSummaries(rows)
}

// FilterEmailIDs 取这些 id 里满足 f (且 boxes 不为空时在其中) 的列表行, 按收件时间倒序。
// 服务端检索命中的邮件用它按本地能判断的条件再过一遍: 服务器不会处理的条件 (如「无标签」) 不会漏。
func (s *Store) FilterEmailIDs(ctx context.Context, accountID string, ids []string, boxes []MailboxRef, f EmailFilter) ([]EmailSummary, error) {
	if len(ids) == 0 {
		return nil, nil
	}
	var where []string
	var args []any
	if len(boxes) > 0 {
		w, a := filterWhere(boxes, f)
		where, args = []string{w}, a
	} else {
		where, args = filterConds(f)
	}
	where = append(where, "e.account_id = ?", "e.id IN (?"+strings.Repeat(",?", len(ids)-1)+")")
	args = append(args, accountID)
	for _, id := range ids {
		args = append(args, id)
	}
	rows, err := s.rd.QueryContext(ctx, `
		SELECT `+summaryColumns+threadCountColumn+`
		FROM emails e
		WHERE `+strings.Join(where, "\n\t\t  AND ")+`
		ORDER BY e.received_at DESC`, args...)
	if err != nil {
		return nil, wrap(CodeQuery, "filter emails by ids", err)
	}
	defer rows.Close()
	return scanSummaries(rows)
}

// ftsQuote 把用户输入当作一个短语字面量。
//
// FTS5 的 MATCH 有自己的查询语法(AND / OR / NEAR / 前缀星号等), 用户随手输入的
// 引号或星号会被当成语法而不是内容, 轻则搜不到, 重则直接语法错误。整体加引号
// 变成短语查询, 内部的引号按 FTS5 规则双写转义。
func ftsQuote(q string) string {
	return `"` + strings.ReplaceAll(q, `"`, `""`) + `"`
}

// escapeLike 转义 LIKE 的通配符, 使其按字面匹配。
func escapeLike(s string) string {
	r := strings.NewReplacer(`\`, `\\`, `%`, `\%`, `_`, `\_`)
	return r.Replace(s)
}

// EmailsByIDs 取这些 id 的列表行, 本地没有的跳过, 结果按收件时间倒序。
func (s *Store) EmailsByIDs(ctx context.Context, accountID string, ids []string) ([]EmailSummary, error) {
	if len(ids) == 0 {
		return nil, nil
	}
	args := make([]any, 0, len(ids)+1)
	args = append(args, accountID)
	for _, id := range ids {
		args = append(args, id)
	}
	rows, err := s.rd.QueryContext(ctx, `
		SELECT `+summaryColumns+threadCountColumn+`
		FROM emails e
		WHERE e.account_id = ? AND e.id IN (?`+strings.Repeat(",?", len(ids)-1)+`)
		ORDER BY e.received_at DESC`,
		args...)
	if err != nil {
		return nil, wrap(CodeQuery, "query emails by ids", err)
	}
	defer rows.Close()
	return scanSummaries(rows)
}

// FillMailboxIDs 给搜索结果填上所在文件夹。
func (s *Store) FillMailboxIDs(ctx context.Context, accountID string, list []EmailSummary) error {
	if len(list) == 0 {
		return nil
	}
	args := make([]any, 0, len(list)+1)
	args = append(args, accountID)
	index := make(map[string]int, len(list))
	for i, e := range list {
		args = append(args, e.ID)
		index[e.ID] = i
	}
	rows, err := s.rd.QueryContext(ctx,
		`SELECT email_id, mailbox_id FROM email_mailboxes
		 WHERE account_id = ? AND email_id IN (?`+strings.Repeat(",?", len(list)-1)+`)`,
		args...)
	if err != nil {
		return wrap(CodeQuery, "query email mailboxes", err)
	}
	defer rows.Close()
	for rows.Next() {
		var emailID, mailboxID string
		if err := rows.Scan(&emailID, &mailboxID); err != nil {
			return wrap(CodeQuery, "scan email mailbox", err)
		}
		if i, ok := index[emailID]; ok {
			list[i].MailboxIDs = append(list[i].MailboxIDs, mailboxID)
		}
	}
	return wrap(CodeQuery, "iterate email mailboxes", rows.Err())
}
