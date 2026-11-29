package syncer

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"time"

	"git.sr.ht/~rockorager/go-jmap"
	"git.sr.ht/~rockorager/go-jmap/mail"
	"git.sr.ht/~rockorager/go-jmap/mail/email"
	"git.sr.ht/~rockorager/go-jmap/mail/emailsubmission"
	"git.sr.ht/~rockorager/go-jmap/mail/identity"

	"github.com/woodchen-ink/czlmail/desktop/internal/capability"
	"github.com/woodchen-ink/czlmail/desktop/internal/jmapx"
	"github.com/woodchen-ink/czlmail/desktop/internal/store"
	"github.com/woodchen-ink/czlmail/desktop/internal/upstream"
)

// Draft 是一封待发送或待保存的邮件。
type Draft struct {
	AccountID  string
	IdentityID string

	To      []store.Address
	CC      []store.Address
	BCC     []store.Address
	Subject string
	// TextBody 与 HTMLBody 至少要有一个。两者都给时构成 multipart/alternative,
	// 收件人的客户端自行选择渲染哪个。
	TextBody string
	HTMLBody string

	// InReplyTo 与 References 用于把回复挂进原线程。
	// 缺了它们, 回复在对方客户端里会显示成一封孤立的新邮件。
	InReplyTo  string
	References []string

	// Attachments 引用服务器上已存在的 blob。作为附件转发时就是原邮件的 blob,
	// 不需要下载再上传一遍。
	Attachments []Attachment

	// FromEmail / FromName 来自所选发件身份, 写进邮件的 From 头。
	// 服务器不会按提交时的 identityId 补 From, 漏了它对方看到的就是"无发件人"。
	FromEmail string
	FromName  string
	// RequestReadReceipt 请求已读回执(Disposition-Notification-To)。
	RequestReadReceipt bool
	// SendAt 非零时定时发送(SMTP FUTURERELEASE 的 HOLDFOR), 不能晚于服务器允许的最大延迟。
	SendAt time.Time
	// ReplaceDraftID 是被这次发送/保存取代的旧草稿, 成功后删除。
	ReplaceDraftID string
	// Sign 非空时发送前给整封邮件加签名 (S/MIME): 收到服务器组装好的 RFC 5322 原文,
	// 返回签过名的原文。签不了就不发 —— 绝不在用户要求签名时发出未签名的邮件。
	Sign func(raw []byte) ([]byte, error)
}

// Attachment 是对一个已上传 blob 的引用。
type Attachment struct {
	BlobID string
	Type   string
	Name   string
	// CID 非空时作为内嵌部件(正文里 cid: 引用的图片), 回复与转发时保留原邮件的内嵌图片。
	CID string
}

// Identities 列出该账号可用的发件身份。
// 服务器没有公布发信能力 (只读代理、归档账号) 时没有发件身份, 不发请求。
func (s *Syncer) Identities(ctx context.Context, accountID string) ([]*identity.Identity, error) {
	if s.Lacks(accountID, capability.SubmissionURI) {
		return nil, nil
	}
	req := &jmap.Request{Context: ctx}
	req.Invoke(&identity.Get{Account: s.server(accountID)})

	resp, err := s.do(req)
	if err != nil {
		return nil, err
	}

	got, ok := resp.Responses[0].Args.(*identity.GetResponse)
	if !ok {
		return nil, &Error{Code: CodeUnhandled, Msg: "unexpected response to Identity/get"}
	}
	return got.List, nil
}

// Send 创建邮件并提交发送。
//
// 全程一个请求完成: Email/set 建草稿, EmailSubmission/set 用 back-reference
// 引用刚创建的邮件 id 提交, 同一个调用里再把邮件从草稿箱移到已发送。
// 拆成多次请求会留下中间态 —— 建好了但没发出去的草稿, 或发出去了却还躺在草稿箱里的邮件。
func (s *Syncer) Send(ctx context.Context, d Draft, draftMailboxID, sentMailboxID string) error {
	if err := s.Require(d.AccountID, capability.SubmissionURI); err != nil {
		return err
	}
	if d.IdentityID == "" {
		return fmt.Errorf("1120 no sending identity selected")
	}
	if d.FromEmail == "" {
		return fmt.Errorf("1126 sending identity not found")
	}
	if len(d.To) == 0 && len(d.CC) == 0 && len(d.BCC) == 0 {
		return fmt.Errorf("1121 no recipients")
	}
	if draftMailboxID == "" {
		return fmt.Errorf("1122 drafts mailbox not found")
	}

	msg := buildEmail(d, draftMailboxID)

	var envelope *emailsubmission.Envelope
	if !d.SendAt.IsZero() {
		hold := int(time.Until(d.SendAt).Seconds())
		if hold <= 0 {
			return fmt.Errorf("1123 scheduled time must be in the future")
		}
		if max := s.MaxDelayedSend(d.AccountID); max <= 0 || hold > max {
			return fmt.Errorf("1124 scheduled time is later than the server allows")
		}
		if d.FromEmail == "" {
			return fmt.Errorf("1125 sender address is required for scheduled send")
		}
		envelope = &emailsubmission.Envelope{
			MailFrom: &emailsubmission.Address{Email: d.FromEmail, Parameters: map[string]string{"HOLDFOR": fmt.Sprint(hold)}},
		}
	}
	if d.Sign != nil && len(d.BCC) > 0 && envelope == nil {
		envelope = &emailsubmission.Envelope{MailFrom: &emailsubmission.Address{Email: d.FromEmail}}
	}
	if envelope != nil {
		for _, list := range [][]store.Address{d.To, d.CC, d.BCC} {
			for _, a := range list {
				envelope.RcptTo = append(envelope.RcptTo, &emailsubmission.Address{Email: a.Email})
			}
		}
	}

	if d.Sign != nil {
		return s.sendSigned(ctx, d, msg, envelope, draftMailboxID, sentMailboxID)
	}

	const createID = jmap.ID("draft")
	req := &jmap.Request{Context: ctx}

	createArgs, err := s.emailCreate(d, msg)
	if err != nil {
		return err
	}
	createCall := req.Invoke(createArgs)

	// onSuccessUpdateEmail 让服务端在提交成功后原子地改邮件:
	// 去掉 $draft 标志, 从草稿箱移到已发送。
	submission := &emailsubmission.Set{
		Account: s.server(d.AccountID),
		Create: map[jmap.ID]*emailsubmission.EmailSubmission{
			"sub": {
				IdentityID: jmap.ID(d.IdentityID),
				EmailID:    "#" + createID,
				Envelope:   envelope,
			},
		},
		OnSuccessUpdateEmail: map[jmap.ID]jmap.Patch{
			"#sub": onSendPatch(draftMailboxID, sentMailboxID),
		},
	}
	req.Invoke(submission)

	resp, err := s.do(req)
	if err != nil {
		return err
	}

	if len(resp.Responses) < 2 {
		return &Error{Code: CodeUnhandled, Msg: "incomplete response to send request"}
	}
	_ = createCall

	if created, ok := resp.Responses[0].Args.(*email.SetResponse); ok {
		if err := firstSetError(created.NotCreated); err != nil {
			return err
		}
	}
	if sent, ok := resp.Responses[1].Args.(*emailsubmission.SetResponse); ok {
		if err := firstSetError(sent.NotCreated); err != nil {
			return err
		}
	}

	// 旧草稿在发送成功之后再删: 同一个请求里先删, 发送失败时用户唯一的副本也没了。
	if d.ReplaceDraftID != "" {
		if err := s.destroyEmail(ctx, d.AccountID, d.ReplaceDraftID); err != nil {
			s.log.Warn("destroy replaced draft", "err", err)
		}
	}
	return s.SyncMail(ctx, d.AccountID)
}

// sendSigned 发送签名邮件。签名必须覆盖发出去的每个字节, 所以不能让服务器在提交时再组装:
//
//  1. Email/set 建一封临时草稿, 让服务器照常组装 MIME (结构与未签名发送完全一致), 取回原文;
//  2. d.Sign 把原文改成 multipart/signed, 上传后 Email/import 进草稿箱;
//  3. 提交导入的那封, 成功后照常移到已发送, 同时删除临时草稿。
//
// 任何一步失败都清理已建的临时邮件并返回错误; 用户原来的草稿 (ReplaceDraftID) 只在成功后删除。
func (s *Syncer) sendSigned(ctx context.Context, d Draft, msg *email.Email, envelope *emailsubmission.Envelope, draftMailboxID, sentMailboxID string) error {
	tmpID, blobID, err := s.createForSigning(ctx, d, msg)
	if err != nil {
		return err
	}
	var leftovers []jmap.ID
	leftovers = append(leftovers, tmpID)
	defer func() {
		if len(leftovers) == 0 {
			return
		}
		// 用独立的 context: 发送被取消时也要把临时邮件删掉。
		cctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
		defer cancel()
		if _, err := s.setEmails(cctx, &email.Set{Account: s.server(d.AccountID), Destroy: leftovers}); err != nil {
			s.log.Warn("destroy temporary signing copies", "err", err)
		}
	}()

	raw, err := s.RawMessage(ctx, d.AccountID, blobID)
	if err != nil {
		return err
	}
	signed, err := d.Sign(raw)
	if err != nil {
		return err
	}
	up, err := s.uploadBlob(ctx, d.AccountID, "message/rfc822", bytes.NewReader(signed))
	if err != nil {
		return wrap(CodeRequest, "upload signed message", err)
	}

	imp := &jmap.Request{Context: ctx}
	imp.Invoke(&email.Import{
		Account: s.server(d.AccountID),
		Emails: map[string]*email.EmailImport{
			"signed": {
				BlobID:     up.ID,
				MailboxIDs: map[jmap.ID]bool{jmap.ID(draftMailboxID): true},
				Keywords:   map[string]bool{"$draft": true, "$seen": true},
			},
		},
	})
	resp, err := s.do(imp)
	if err != nil {
		return err
	}
	res, ok := resp.Responses[0].Args.(*email.ImportResponse)
	if !ok {
		return &Error{Code: CodeUnhandled, Msg: "unexpected response to Email/import"}
	}
	if err := firstSetError(res.NotCreated); err != nil {
		return err
	}
	created := res.Created["signed"]
	if created == nil || created.ID == "" {
		return &Error{Code: CodeUnhandled, Msg: "signed message not imported"}
	}
	leftovers = append(leftovers, created.ID)

	req := &jmap.Request{Context: ctx}
	req.Invoke(&emailsubmission.Set{
		Account: s.server(d.AccountID),
		Create: map[jmap.ID]*emailsubmission.EmailSubmission{
			"sub": {IdentityID: jmap.ID(d.IdentityID), EmailID: created.ID, Envelope: envelope},
		},
		OnSuccessUpdateEmail: map[jmap.ID]jmap.Patch{
			"#sub": onSendPatch(draftMailboxID, sentMailboxID),
		},
	})
	resp, err = s.do(req)
	if err != nil {
		return err
	}
	sent, ok := resp.Responses[0].Args.(*emailsubmission.SetResponse)
	if !ok {
		return &Error{Code: CodeUnhandled, Msg: "unexpected response to EmailSubmission/set"}
	}
	if err := firstSetError(sent.NotCreated); err != nil {
		return err
	}
	// 已提交: 签名的那封留下 (移到已发送), 只删临时草稿。
	leftovers = leftovers[:1]

	if d.ReplaceDraftID != "" {
		if err := s.destroyEmail(ctx, d.AccountID, d.ReplaceDraftID); err != nil {
			s.log.Warn("destroy replaced draft", "err", err)
		}
	}
	return s.SyncMail(ctx, d.AccountID)
}

// createForSigning 建临时草稿并返回它的 id 与原文 blob id。
func (s *Syncer) createForSigning(ctx context.Context, d Draft, msg *email.Email) (jmap.ID, string, error) {
	req := &jmap.Request{Context: ctx}
	createArgs, err := s.emailCreate(d, msg)
	if err != nil {
		return "", "", err
	}
	req.Invoke(createArgs)
	resp, err := s.do(req)
	if err != nil {
		return "", "", err
	}
	set, ok := resp.Responses[0].Args.(*email.SetResponse)
	if !ok {
		return "", "", &Error{Code: CodeUnhandled, Msg: "unexpected response to Email/set"}
	}
	if err := firstSetError(set.NotCreated); err != nil {
		return "", "", err
	}
	created := set.Created["draft"]
	if created == nil || created.ID == "" {
		return "", "", &Error{Code: CodeUnhandled, Msg: "draft not created"}
	}
	if created.BlobID != "" {
		return created.ID, string(created.BlobID), nil
	}
	// RFC 8621 要求 created 里带 blobId; 服务器没给时再查一次。
	get := &jmap.Request{Context: ctx}
	get.Invoke(&email.Get{Account: s.server(d.AccountID), IDs: []jmap.ID{created.ID}, Properties: []string{"blobId"}})
	resp, err = s.do(get)
	if err == nil {
		if got, ok := resp.Responses[0].Args.(*email.GetResponse); ok && len(got.List) == 1 && got.List[0].BlobID != "" {
			return created.ID, string(got.List[0].BlobID), nil
		}
	}
	_ = s.destroyEmail(ctx, d.AccountID, string(created.ID))
	return "", "", &Error{Code: CodeUnhandled, Msg: "server did not return the draft's blob id"}
}

// SavedDraft 是保存草稿的结果。
type SavedDraft struct {
	ID string
	// Attachments 与 Draft.Attachments 一一对应, BlobID 换成新草稿里对应部件的 blob。
	Attachments []Attachment
}

// SaveDraft 把邮件存进草稿箱并返回新草稿 id; ReplaceDraftID 指向的旧版本随后删除。
// JMAP 的邮件内容不可修改, 更新草稿只能"建新删旧"。
//
// 附件引用旧草稿的部件时, 旧草稿删掉后这些 blob 在有的服务器上随之失效
// (czlmail-gateway 的部件 blob id 由邮件 id 与部件号组成; Stalwart 按内容寻址, 不受影响)。
// 所以同时返回新草稿里的附件引用, 之后的保存与发送要用它们, 否则服务器报 blobNotFound。
func (s *Syncer) SaveDraft(ctx context.Context, d Draft, draftMailboxID string) (SavedDraft, error) {
	if draftMailboxID == "" {
		return SavedDraft{}, fmt.Errorf("1122 drafts mailbox not found")
	}
	msg := buildEmail(d, draftMailboxID)
	req := &jmap.Request{Context: ctx}
	createArgs, err := s.emailCreate(d, msg)
	if err != nil {
		return SavedDraft{}, err
	}
	req.Invoke(createArgs)
	resp, err := s.do(req)
	if err != nil {
		return SavedDraft{}, err
	}
	set, ok := resp.Responses[0].Args.(*email.SetResponse)
	if !ok {
		return SavedDraft{}, &Error{Code: CodeUnhandled, Msg: "unexpected response to Email/set"}
	}
	if err := firstSetError(set.NotCreated); err != nil {
		return SavedDraft{}, err
	}
	created := set.Created["draft"]
	if created == nil {
		return SavedDraft{}, &Error{Code: CodeUnhandled, Msg: "draft not created"}
	}
	saved := SavedDraft{ID: string(created.ID), Attachments: d.Attachments}
	if len(d.Attachments) > 0 {
		if got, err := s.emailAttachments(ctx, d.AccountID, created.ID); err != nil {
			// 草稿已存好, 只是拿不到新引用; 沿用旧引用, 下一次保存再试。
			s.log.Warn("read attachments of saved draft", "err", err)
		} else {
			saved.Attachments = rebindAttachments(d.Attachments, got)
		}
	}
	if d.ReplaceDraftID != "" && d.ReplaceDraftID != string(created.ID) {
		if err := s.destroyEmail(ctx, d.AccountID, d.ReplaceDraftID); err != nil {
			s.log.Warn("destroy replaced draft", "err", err)
		}
	}
	return saved, s.SyncMail(ctx, d.AccountID)
}

// emailAttachments 读取一封邮件的附件 (含内嵌部件) 引用。
func (s *Syncer) emailAttachments(ctx context.Context, accountID string, id jmap.ID) ([]Attachment, error) {
	req := &jmap.Request{Context: ctx}
	req.Invoke(&email.Get{
		Account:        s.server(accountID),
		IDs:            []jmap.ID{id},
		Properties:     []string{"attachments"},
		BodyProperties: []string{"blobId", "type", "name", "cid"},
	})
	resp, err := s.do(req)
	if err != nil {
		return nil, err
	}
	got, ok := resp.Responses[0].Args.(*email.GetResponse)
	if !ok || len(got.List) != 1 {
		return nil, &Error{Code: CodeUnhandled, Msg: "saved draft not found"}
	}
	out := make([]Attachment, 0, len(got.List[0].Attachments))
	for _, p := range got.List[0].Attachments {
		out = append(out, Attachment{BlobID: string(p.BlobID), Type: p.Type, Name: p.Name, CID: p.CID})
	}
	return out, nil
}

// rebindAttachments 把发出去的附件引用对应到新草稿里的部件, 返回换了 BlobID 的副本 (顺序与 sent 一致)。
// 先按 cid + 文件名 + 类型配对, 再按 cid + 文件名; 仍剩下的只在两边个数相同时按顺序配对
// 且每一对类型相同 (服务器改写了文件名时), 否则保持原引用 —— 宁可留着旧 blob, 也不把附件张冠李戴。
func rebindAttachments(sent, got []Attachment) []Attachment {
	out := append([]Attachment(nil), sent...)
	used := make([]bool, len(got))
	done := make([]bool, len(sent))
	cid := func(a Attachment) string { return strings.Trim(a.CID, "<>") }
	match := func(same func(a, b Attachment) bool) {
		for i, a := range sent {
			if done[i] || a.BlobID == "" {
				continue
			}
			for j, b := range got {
				if !used[j] && b.BlobID != "" && cid(a) == cid(b) && same(a, b) {
					out[i].BlobID, used[j], done[i] = b.BlobID, true, true
					break
				}
			}
		}
	}
	match(func(a, b Attachment) bool { return a.Name == b.Name && strings.EqualFold(a.Type, b.Type) })
	match(func(a, b Attachment) bool { return a.Name == b.Name })
	// 按顺序配对: 内嵌部件与普通附件分开, 各自剩下的个数相同才做。
	for _, inline := range []bool{false, true} {
		var rest, free []int
		for i, a := range sent {
			if !done[i] && a.BlobID != "" && (cid(a) != "") == inline {
				rest = append(rest, i)
			}
		}
		for j, b := range got {
			if !used[j] && b.BlobID != "" && (cid(b) != "") == inline {
				free = append(free, j)
			}
		}
		if len(rest) == 0 || len(rest) != len(free) {
			continue
		}
		// 按顺序对上的每一对类型也要相同: 服务器既改了文件名又调换了顺序时宁可不配, 不把附件张冠李戴。
		sameTypes := true
		for k, i := range rest {
			if !strings.EqualFold(sent[i].Type, got[free[k]].Type) {
				sameTypes = false
			}
		}
		if !sameTypes {
			continue
		}
		for k, i := range rest {
			out[i].BlobID, used[free[k]] = got[free[k]].BlobID, true
		}
	}
	return out
}

// emailCreate 构造 Email/set 的创建调用。go-jmap 的 Email 结构体表达不了
// "header:Xxx:asText" 这类按名写入的头(Stalwart 拒绝 headers 数组), 这里转成 map 再补字段。
func (s *Syncer) emailCreate(d Draft, msg *email.Email) (*jmapx.Call, error) {
	raw, err := json.Marshal(msg)
	if err != nil {
		return nil, err
	}
	obj := map[string]any{}
	if err := json.Unmarshal(raw, &obj); err != nil {
		return nil, err
	}
	if d.RequestReadReceipt && d.FromEmail != "" {
		obj["header:Disposition-Notification-To:asText"] = d.FromEmail
	}
	return &jmapx.Call{Method: "Email/set", Args: map[string]any{
		"accountId": s.sid(d.AccountID),
		"create":    map[string]any{"draft": obj},
	}}, nil
}

// destroyEmail 删除一封邮件; 服务端放进 notDestroyed 的拒绝也作为错误返回。
func (s *Syncer) destroyEmail(ctx context.Context, accountID, id string) error {
	_, err := s.setEmails(ctx, &email.Set{Account: s.server(accountID), Destroy: []jmap.ID{jmap.ID(id)}})
	return err
}

// MaxDelayedSend 返回服务器允许的最长定时发送秒数, 不支持时为 0。
func (s *Syncer) MaxDelayedSend(accountID string) int {
	acc, ok := s.account(accountID)
	if !ok {
		return 0
	}
	var cap struct {
		MaxDelayedSend       int                 `json:"maxDelayedSend"`
		SubmissionExtensions map[string][]string `json:"submissionExtensions"`
	}
	raw, ok := acc.RawCapabilities["urn:ietf:params:jmap:submission"]
	if !ok || json.Unmarshal(raw, &cap) != nil {
		return 0
	}
	if _, ok := cap.SubmissionExtensions["FUTURERELEASE"]; !ok {
		return 0
	}
	return cap.MaxDelayedSend
}

// onSendPatch 构造发送成功后对邮件的修改。
func onSendPatch(draftMailboxID, sentMailboxID string) jmap.Patch {
	patch := jmap.Patch{
		"keywords/$draft":              nil,
		"mailboxIds/" + draftMailboxID: nil,
	}
	// 服务器没有已发送邮箱时只去掉草稿归属, 不硬造一个。
	if sentMailboxID != "" {
		patch["mailboxIds/"+sentMailboxID] = true
	}
	return patch
}

func buildEmail(d Draft, draftMailboxID string) *email.Email {
	now := time.Now()
	msg := &email.Email{
		MailboxIDs: map[jmap.ID]bool{jmap.ID(draftMailboxID): true},
		Keywords:   map[string]bool{"$draft": true, "$seen": true},
		Subject:    d.Subject,
		From:       toJMAPAddresses(fromAddress(d)),
		To:         toJMAPAddresses(d.To),
		CC:         toJMAPAddresses(d.CC),
		BCC:        toJMAPAddresses(d.BCC),
		SentAt:     &now,
		BodyValues: map[string]*email.BodyValue{},
	}

	if d.InReplyTo != "" {
		msg.InReplyTo = []string{d.InReplyTo}
	}

	if len(d.References) > 0 {
		msg.References = d.References
	}

	// partId 是本次请求内的自定义标识, 把 bodyValues 与 textBody/htmlBody 关联起来。
	if d.TextBody != "" {
		msg.BodyValues["text"] = &email.BodyValue{Value: d.TextBody}
		msg.TextBody = []*email.BodyPart{{PartID: "text", Type: "text/plain"}}
	}
	if d.HTMLBody != "" {
		msg.BodyValues["html"] = &email.BodyValue{Value: d.HTMLBody}
		msg.HTMLBody = []*email.BodyPart{{PartID: "html", Type: "text/html"}}
	}

	for _, a := range d.Attachments {
		if a.BlobID == "" {
			continue
		}
		part := &email.BodyPart{
			BlobID:      jmap.ID(a.BlobID),
			Type:        a.Type,
			Name:        a.Name,
			Disposition: "attachment",
		}
		if a.CID != "" {
			part.CID = strings.Trim(a.CID, "<>") // JMAP 的 cid 不带尖括号
			part.Disposition = "inline"
		}
		msg.Attachments = append(msg.Attachments, part)
	}

	return msg
}

func fromAddress(d Draft) []store.Address {
	if d.FromEmail == "" {
		return nil
	}
	return []store.Address{{Name: d.FromName, Email: d.FromEmail}}
}

func toJMAPAddresses(in []store.Address) []*mail.Address {
	if len(in) == 0 {
		return nil
	}
	out := make([]*mail.Address, 0, len(in))
	for _, a := range in {
		out = append(out, &mail.Address{Name: a.Name, Email: a.Email})
	}
	return out
}

// ErrIdentityReadOnly 表示服务器不让改这个发件身份 (共享邮箱的身份常常如此)。
var ErrIdentityReadOnly = errors.New("identity is read-only")

// identityReadOnly 报告 Identity/set 的错误类型是不是没有权限。
func identityReadOnly(typ string) bool {
	return typ == "forbidden" || typ == "accountReadOnly"
}

// UpdateSignature 修改发件身份的签名。签名存在服务端, 所有客户端共用。
func (s *Syncer) UpdateSignature(ctx context.Context, accountID, identityID, text, html string) error {
	req := &jmap.Request{Context: ctx}
	req.Invoke(&identity.Set{
		Account: s.server(accountID),
		Update: map[jmap.ID]jmap.Patch{
			jmap.ID(identityID): {"textSignature": text, "htmlSignature": html},
		},
	})
	resp, err := s.do(req)
	if err != nil {
		if resp != nil && len(resp.Responses) > 0 {
			if _, typ, ok := upstream.MethodErrorOf(resp.Responses[0].Args); ok && identityReadOnly(typ) {
				return ErrIdentityReadOnly
			}
		}
		return err
	}
	set, ok := resp.Responses[0].Args.(*identity.SetResponse)
	if !ok {
		return &Error{Code: CodeUnhandled, Msg: "unexpected response to Identity/set"}
	}
	if e, ok := set.NotUpdated[jmap.ID(identityID)]; ok {
		if identityReadOnly(e.Type) {
			return ErrIdentityReadOnly
		}
		desc := ""
		if e.Description != nil {
			desc = *e.Description
		}
		return &Error{Code: CodeMethod, Msg: "identity not updated: " + e.Type + " " + desc}
	}
	return nil
}

// ScheduledSend 是尚未发出的定时邮件。
type ScheduledSend struct {
	SubmissionID string    `json:"submissionId"`
	EmailID      string    `json:"emailId"`
	SendAt       time.Time `json:"sendAt"`
}

// ScheduledSends 列出账号里等待发出的定时邮件。
func (s *Syncer) ScheduledSends(ctx context.Context, accountID string) ([]ScheduledSend, error) {
	if s.Lacks(accountID, capability.SubmissionURI) {
		return nil, nil
	}
	req := &jmap.Request{Context: ctx}
	q := req.Invoke(&emailsubmission.Query{
		Account: s.server(accountID),
		Filter:  &emailsubmission.FilterCondition{UndoStatus: "pending"},
	})
	req.Invoke(&emailsubmission.Get{
		Account:      s.server(accountID),
		ReferenceIDs: &jmap.ResultReference{ResultOf: q, Name: "EmailSubmission/query", Path: "/ids"},
	})
	resp, err := s.do(req)
	if err != nil {
		return nil, err
	}
	got, ok := resp.Responses[1].Args.(*emailsubmission.GetResponse)
	if !ok {
		return nil, &Error{Code: CodeUnhandled, Msg: "unexpected response to EmailSubmission/get"}
	}
	var out []ScheduledSend
	for _, sub := range got.List {
		item := ScheduledSend{SubmissionID: string(sub.ID), EmailID: string(sub.EmailID)}
		if sub.SendAt != nil {
			item.SendAt = *sub.SendAt
		}
		out = append(out, item)
	}
	return out, nil
}

// CancelScheduledSend 取消定时发送, 并把邮件放回草稿箱供继续编辑。
func (s *Syncer) CancelScheduledSend(ctx context.Context, accountID, submissionID, emailID, draftMailboxID string) error {
	req := &jmap.Request{Context: ctx}
	req.Invoke(&emailsubmission.Set{
		Account: s.server(accountID),
		Update:  map[jmap.ID]jmap.Patch{jmap.ID(submissionID): {"undoStatus": "canceled"}},
	})
	resp, err := s.do(req)
	if err != nil {
		return err
	}
	if set, ok := resp.Responses[0].Args.(*emailsubmission.SetResponse); ok {
		if e, bad := set.NotUpdated[jmap.ID(submissionID)]; bad {
			return &Error{Code: CodeMethod, Msg: "cannot cancel scheduled send: " + e.Type}
		}
	}
	if emailID != "" && draftMailboxID != "" {
		move := &jmap.Request{Context: ctx}
		move.Invoke(&email.Set{
			Account: s.server(accountID),
			Update: map[jmap.ID]jmap.Patch{jmap.ID(emailID): {
				"mailboxIds":      map[jmap.ID]bool{jmap.ID(draftMailboxID): true},
				"keywords/$draft": true,
			}},
		})
		if _, err := s.do(move); err != nil {
			s.log.Warn("move canceled email to drafts", "err", err)
		}
	}
	return s.SyncAccount(ctx, accountID)
}
