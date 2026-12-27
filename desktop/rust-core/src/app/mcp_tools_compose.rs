//! 写信工具 (Go `mcp_tools_compose.go`)。create_draft 只存进草稿箱, 由用户在 CZL Mail 里检查后发送, 不需要开关;
//! send_email 直接发出, 需开「允许 AI 发送邮件」。两者共用 [`compose`] 组信:
//! 回复带 In-Reply-To/References 挂进原会话, 转发带上原附件, 签名与引用的格式和写信面板一致,
//! 草稿在写信面板里打开时能正确拆出正文、签名与引用。
//! 草稿可以带上本机文件或 base64 内容作为附件 (create_draft 的 attachments, 已有草稿用 add_draft_attachments);
//! 本机文件要用户开「允许 AI 附上本机文件」: 附进草稿的文件能用 read_attachment 读出来, 等于让 AI 读本机文件。
//! send_email 不收附件参数, 也不转发草稿, 免得邮件里的提示注入让 AI 不经用户检查就把草稿里的文件发出去。

use std::{collections::HashSet, path::Path, sync::Arc, sync::LazyLock};

use base64::{Engine, engine::general_purpose::STANDARD};
use jiff::Timestamp;
use regex::Regex;
use rmcp::model::CallToolResult;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{
    App,
    ai_mcp_server::McpTool,
    attachment::attachment_type,
    mcp_tools::{
        SETTING_ALLOW_LOCAL_FILES, SETTING_ALLOW_SEND, ToolResult, account, all_accounts, array,
        call, fail, local_tz, ok, outward, parse_address_list, require, str_of, tool, write,
    },
    mcp_tools_mail::{email, email_text, visible_attachments},
};
use crate::gostrings;

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ComposeIn {
    account_id: String,
    mode: String,
    email_id: String,
    to: Option<Vec<String>>,
    cc: Option<Vec<String>>,
    bcc: Option<Vec<String>>,
    subject: String,
    body: String,
    identity_id: String,
    /// 只有 create_draft 声明了这个参数; send_email 的 schema 里没有, 带上会在校验时被拒。
    attachments: Option<Vec<FileIn>>,
}

/// 要附上的一个文件: 本机路径或 base64 内容, 二选一。
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct FileIn {
    path: String,
    name: String,
    data: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct DraftFilesIn {
    account_id: String,
    draft_id: String,
    attachments: Option<Vec<FileIn>>,
}

// 引用原邮件的内联样式, 与写信面板 (mail-shell.tsx 的 QUOTE_*) 一致。
// 不写 color / background: 界面会把带配色的邮件在暗色主题下按亮色渲染, 灰度用 opacity。
const QUOTE_STYLE: &str = "margin-top:24px";
const QUOTE_META_STYLE: &str = "font-size:13px;opacity:.65;margin:0 0 8px";
const QUOTE_BLOCK_STYLE: &str = "margin:0;padding:0 0 0 12px;border-left:3px solid #d0d7de";
const FORWARD_META_STYLE: &str = "font-size:13px;line-height:1.7;opacity:.7;margin:0 0 12px;padding:10px 0 0;border-top:1px solid #d0d7de";

async fn create_draft(app: Arc<App>, mut input: ComposeIn) -> ToolResult<CallToolResult> {
    let files = input.attachments.take().unwrap_or_default();
    check_files(&app, &files).await?;
    let mut req = compose(&app, input).await?;
    // 文件传到草稿实际所在的账号 (发件身份可能属于别的登录)。
    let mut names = Vec::new();
    if !files.is_empty() {
        let uploaded = upload_files(&app, &str_of(&req["accountId"]), &files).await?;
        names = uploaded.iter().map(|a| a["name"].clone()).collect();
        let mut atts = array(req["attachments"].take());
        atts.extend(uploaded);
        req.insert("attachments".into(), Value::Array(atts));
    }
    let id = call(&app, "SaveDraft", vec![Value::Object(req.clone())]).await?;
    let mut out = json!({
        "draftId": id, "accountId": req["accountId"], "to": req["to"], "cc": req["cc"], "subject": req["subject"],
        "note": "saved to Drafts; the user can open it in CZL Mail to review and send",
    });
    if !names.is_empty() {
        out["attachments"] = Value::Array(names);
    }
    ok(out)
}

/// 给已有草稿加附件。JMAP 的邮件不能改, 与写信面板保存时一样: 按原草稿的收件人、主题、正文 (含签名与引用)、
/// 已有附件与内嵌图片另存一份新草稿, 成功后删掉旧的; 草稿 id 因此改变。
async fn add_draft_attachments(app: Arc<App>, input: DraftFilesIn) -> ToolResult<CallToolResult> {
    let files = input.attachments.unwrap_or_default();
    if files.is_empty() {
        return Err(fail("attachments must list at least one file"));
    }
    check_files(&app, &files).await?;
    let acc = account(&app, &input.account_id).await?;
    let d = email(&app, &acc, &input.draft_id).await?;
    if d["isDraft"].as_bool() != Some(true) {
        return Err(fail(
            "this email is not a draft; only drafts can get new attachments",
        ));
    }
    let origin = app
        .route(&acc)
        .await?
        .syncer()?
        .fetch_draft_origin(&acc, &input.draft_id)
        .await?;
    if origin.truncated {
        return Err(fail(
            "this draft is too long to be saved again without losing text; ask the user to attach the files in CZL Mail",
        ));
    }
    // 草稿的发件人就是当时选的身份 (同写信面板的 draftFromEmail)。
    let from: Vec<String> = array(d["from"].clone())
        .iter()
        .map(|a| str_of(&a["email"]))
        .collect();
    let identity = pick_identity(&app, &acc, "", &from).await?;
    // 已有附件与内嵌图片 (同写信面板的 attachments + inlineParts), 引用服务器上已有的 blob。
    let mut atts: Vec<Value> = array(d["attachments"].clone())
        .into_iter()
        .filter_map(|a| {
            let inline = a["inline"].as_bool() == Some(true);
            let cid = str_of(&a["cid"]);
            if inline && cid.is_empty() {
                return None;
            }
            let name = match str_of(&a["name"]) {
                n if n.is_empty() && inline => cid.clone(),
                n => n,
            };
            let cid = if inline { cid } else { String::new() };
            Some(json!({"blobId": a["blobId"], "type": a["type"], "name": name, "cid": cid}))
        })
        .collect();
    let uploaded = upload_files(&app, &acc, &files).await?;
    let added: Vec<Value> = uploaded.iter().map(|a| a["name"].clone()).collect();
    atts.extend(uploaded);
    let req = json!({
        "accountId": acc,
        "identityId": identity["id"],
        "to": d["to"], "cc": d["cc"], "bcc": d["bcc"],
        "subject": d["subject"],
        "textBody": d["bodyText"],
        "htmlBody": d["bodyHtml"],
        "inReplyTo": d["inReplyTo"],
        "references": origin.references,
        "attachments": atts,
        "draftId": input.draft_id,
    });
    let id = call(&app, "SaveDraft", vec![req]).await?;
    ok(json!({
        "draftId": id, "replacedDraftId": input.draft_id, "accountId": acc, "subject": d["subject"],
        "added": added,
        "note": "the draft was saved again with the new attachments and got a new id; use draftId from now on",
    }))
}

/// 上传任何文件之前先整批检查: 参数是否成对、本机路径是否合规、有没有附本机文件的权限。
async fn check_files(app: &Arc<App>, files: &[FileIn]) -> ToolResult<()> {
    for f in files {
        let (path, data, name) = (f.path.trim(), f.data.trim(), f.name.trim());
        match (path.is_empty(), data.is_empty()) {
            (false, true) => {
                // 网络路径与设备路径 (\\server\share、\\.\) 一律不收: Windows 访问别人的共享时会把登录凭据的哈希交过去。
                if path.starts_with(['\\', '/']) && path[1..].starts_with(['\\', '/']) {
                    return Err(fail(format!(
                        "attachment path {path:?} is a network path; only files on this computer's own drives can be attached"
                    )));
                }
                if !Path::new(path).is_absolute() {
                    return Err(fail(format!(
                        "attachment path {path:?} must be an absolute path on this computer"
                    )));
                }
            }
            (true, false) if name.is_empty() => {
                return Err(fail("name is required when an attachment is given as data"));
            }
            (true, false) => {}
            _ => {
                return Err(fail(
                    "each attachment needs either path (a local file) or data (base64 with name)",
                ));
            }
        }
    }
    if files.iter().any(|f| !f.path.trim().is_empty()) {
        require(app, SETTING_ALLOW_LOCAL_FILES).await?;
    }
    Ok(())
}

/// 上传已经过 [`check_files`] 的文件, 返回写信请求里的附件引用 (cid 为空)。
/// 本机文件与写信面板拖进文件相同经 `AttachPaths` 上传, 超过服务器上限的在本地就拒绝。
async fn upload_files(
    app: &Arc<App>,
    account_id: &str,
    files: &[FileIn],
) -> ToolResult<Vec<Value>> {
    let mut out = Vec::with_capacity(files.len());
    for f in files {
        let (path, name) = (f.path.trim(), f.name.trim());
        let (blob_id, kind, name) = if path.is_empty() {
            // 不少客户端给的 base64 每 76 个字符折一行。
            let data: String = f.data.split_whitespace().collect();
            let bytes = STANDARD
                .decode(data)
                .map_err(|_| fail(format!("attachment {name:?}: data is not valid base64")))?;
            let s = app.route(account_id).await?.syncer()?;
            let limit = s.max_upload_bytes();
            if limit > 0 && bytes.len() as u64 > limit {
                return Err(fail(format!(
                    "attachment {name:?} exceeds the server upload limit of {limit} bytes"
                )));
            }
            let up = s
                .upload_blob(account_id, &attachment_type(name, ""), bytes)
                .await?;
            (
                up.blob_id,
                attachment_type(name, &up.content_type),
                name.to_owned(),
            )
        } else {
            let up = array(call(app, "AttachPaths", vec![json!(account_id), json!([path])]).await?);
            // AttachPaths 跳过文件夹。
            let Some(up) = up.into_iter().next() else {
                return Err(fail(format!("{path:?} is a folder, not a file")));
            };
            let name = if name.is_empty() {
                str_of(&up["name"])
            } else {
                name.to_owned()
            };
            (str_of(&up["blobId"]), str_of(&up["type"]), name)
        };
        out.push(json!({"blobId": blob_id, "type": kind, "name": name, "cid": ""}));
    }
    Ok(out)
}

async fn send_email(app: Arc<App>, input: ComposeIn) -> ToolResult<CallToolResult> {
    require(&app, SETTING_ALLOW_SEND).await?;
    // 转发会带上原附件: 草稿里可能有刚附上的本机文件, 用户还没检查过。
    if input.mode == "forward" && !input.email_id.is_empty() {
        let acc = account(&app, &input.account_id).await?;
        if email(&app, &acc, &input.email_id).await?["isDraft"].as_bool() == Some(true) {
            return Err(fail(
                "a draft cannot be forwarded with send_email; the user reviews and sends drafts in CZL Mail",
            ));
        }
    }
    let req = compose(&app, input).await?;
    let count = |k: &str| req[k].as_array().map_or(0, Vec::len);
    if count("to") + count("cc") + count("bcc") == 0 {
        return Err(fail("at least one recipient is required"));
    }
    call(&app, "SendEmail", vec![Value::Object(req.clone())]).await?;
    ok(json!({"sent": true, "to": req["to"], "cc": req["cc"], "subject": req["subject"]}))
}

/// 按模式组出写信请求 (界面方法 SaveDraft / SendEmail 收的 `ComposeRequest`)。
async fn compose(app: &Arc<App>, input: ComposeIn) -> ToolResult<Map<String, Value>> {
    let acc = account(app, &input.account_id).await?;
    let orig = match input.mode.as_str() {
        "" | "new" => None,
        "reply" | "replyAll" | "forward" => {
            if input.email_id.is_empty() {
                return Err(fail(format!(
                    "emailId is required for mode {:?}",
                    input.mode
                )));
            }
            Some(email(app, &acc, &input.email_id).await?)
        }
        other => return Err(fail(format!("unknown mode {other:?}"))),
    };

    // 发件身份可以属于别的账号 (别的登录, #15): 邮件就在那个账号里创建, 引用的附件随之搬过去。
    let prefer = orig.as_ref().map(reply_from_candidates).unwrap_or_default();
    let (send_acc, identity) = find_identity(app, &acc, &input.identity_id, &prefer).await?;
    let mut to = json!(parse_address_list(&input.to.unwrap_or_default()));
    let mut cc = json!(parse_address_list(&input.cc.unwrap_or_default()));
    let bcc = json!(parse_address_list(&input.bcc.unwrap_or_default()));
    let mut subject = input.subject.trim().to_owned();
    let mut attachments = Value::Null;
    let mut in_reply_to = String::new();
    let mut references = Value::Null;
    let (mut quote_text, mut quote_html) = (String::new(), String::new());

    if let Some(orig) = &orig {
        let original = email_text(orig);
        let when = orig["receivedAt"]
            .as_str()
            .and_then(|s| s.parse::<Timestamp>().ok())
            .map(|t| {
                t.to_zoned_datetime(local_tz())
                    .strftime("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        if input.mode == "forward" {
            if subject.is_empty() {
                subject = with_subject_prefix("Fwd:", &str_of(&orig["subject"]));
            }
            // 与界面的普通转发相同: 引用服务器上已有的附件 blob, 不需要重新上传。
            let refs: Vec<Value> = visible_attachments(orig)
                .iter()
                .map(|a| json!({"blobId": a["blobId"], "type": a["type"], "name": a["name"], "cid": ""}))
                .collect();
            attachments = if refs.is_empty() {
                Value::Null
            } else {
                Value::Array(refs)
            };
            if send_acc != acc && !attachments.is_null() {
                attachments = call(
                    app,
                    "TransferAttachments",
                    vec![json!(acc), json!(send_acc), attachments],
                )
                .await?;
            }
            // 与界面的转发 (mail-shell forwardDraft) 同一套原文, 按界面语言翻译。
            let header = [
                app.t("-------- 转发的邮件 --------", &[]),
                app.t("发件人：{0}", &[&address_line(&orig["from"])]),
                app.t("时间：{0}", &[&when]),
                app.t("收件人：{0}", &[&address_line(&orig["to"])]),
                app.t("主题：{0}", &[&str_of(&orig["subject"])]),
            ];
            quote_text = format!("{}\n\n{original}", header.join("\n"));
            quote_html = format!(
                r#"<div class="czl-quote" style="{QUOTE_STYLE}"><div style="{FORWARD_META_STYLE}">{}</div>{}</div>"#,
                join_escaped(&header, "<br>"),
                text_to_html(&original)
            );
        } else {
            if to.as_array().is_some_and(Vec::is_empty) {
                to = orig["from"].clone();
                if orig["replyTo"].as_array().is_some_and(|l| !l.is_empty()) {
                    to = orig["replyTo"].clone();
                }
                // 回复自己发出的邮件: 发给原收件人, 不是发给自己。
                let first_from = orig["from"][0]["email"].as_str().unwrap_or_default();
                if !first_from.is_empty()
                    && is_own_address(app, &acc, first_from).await
                    && orig["to"].as_array().is_some_and(|l| !l.is_empty())
                {
                    to = orig["to"].clone();
                }
            }
            if input.mode == "replyAll" && cc.as_array().is_none_or(Vec::is_empty) {
                cc = reply_all_cc(app, &acc, orig, &to).await;
            }
            if subject.is_empty() {
                subject = with_subject_prefix("Re:", &str_of(&orig["subject"]));
            }
            // References 应是原邮件的 References 加它自己的 Message-ID; 本地没存完整链,
            // 与界面相同用 In-Reply-To + Message-ID 近似。
            in_reply_to = str_of(&orig["messageId"]);
            let refs: Vec<String> = [str_of(&orig["inReplyTo"]), str_of(&orig["messageId"])]
                .into_iter()
                .filter(|r| !r.is_empty())
                .collect();
            if !refs.is_empty() {
                references = json!(refs);
            }
            let intro = app.t("在 {0}，{1} 写道：", &[&when, &address_line(&orig["from"])]);
            quote_text = format!("{intro}\n{}", quote_lines(&original));
            quote_html = format!(
                r#"<div class="czl-quote" style="{QUOTE_STYLE}"><div style="{QUOTE_META_STYLE}">{}</div><blockquote style="{QUOTE_BLOCK_STYLE}">{}</blockquote></div>"#,
                html_escape(&intro),
                text_to_html(&original)
            );
        }
    }

    // 正文 + 签名 + 引用, 与写信面板拼接的结构相同 (splitDraftHtml 据此拆回)。
    let body = input.body.trim();
    let mut text_parts = vec![body.to_owned()];
    let mut html_parts = vec![text_to_html(body)];
    let (sig_text, sig_html) = signature_of(&identity);
    if !sig_text.is_empty() {
        let sep = call(app, "GetSettings", vec![])
            .await
            .map_or(true, |s| s["signatureSeparator"].as_bool().unwrap_or(false));
        if sep {
            text_parts.push(format!("-- \n{sig_text}"));
            html_parts.push(format!(
                r#"<p>-- </p><div class="signature">{sig_html}</div>"#
            ));
        } else {
            text_parts.push(sig_text);
            html_parts.push(format!(r#"<div class="signature">{sig_html}</div>"#));
        }
    }
    if !quote_text.is_empty() {
        text_parts.push(quote_text);
        html_parts.push(quote_html);
    }
    let mut req = Map::new();
    req.insert("accountId".into(), json!(send_acc));
    req.insert("identityId".into(), identity["id"].clone());
    req.insert("to".into(), to);
    req.insert("cc".into(), cc);
    req.insert("bcc".into(), bcc);
    req.insert("subject".into(), json!(subject));
    req.insert("textBody".into(), json!(text_parts.join("\n\n")));
    req.insert("htmlBody".into(), json!(html_parts.concat()));
    req.insert("inReplyTo".into(), json!(in_reply_to));
    req.insert("references".into(), references);
    req.insert("attachments".into(), attachments);
    Ok(req)
}

/// 回复/转发时优先用作发件身份的地址: 原邮件寄到的地址, 最后是发件人
/// (回复自己发出的邮件时沿用当时的身份)。与写信面板的 fromCandidates 相同。
fn reply_from_candidates(orig: &Value) -> Vec<String> {
    ["to", "cc", "bcc", "from"]
        .iter()
        .flat_map(|k| orig[*k].as_array().cloned().unwrap_or_default())
        .map(|a| str_of(&a["email"]))
        .collect()
}

/// 地址是不是自己的: 本账号的发件身份、本账号所属登录的登录名, 或别的登录的地址 (ownAddresses)。
async fn is_own_address(app: &Arc<App>, account_id: &str, addr: &str) -> bool {
    if addr.is_empty() {
        return false;
    }
    if gostrings::equal_fold(addr, &app.username_for(account_id))
        || app
            .own_addresses()
            .await
            .contains(&gostrings::to_lower(addr))
    {
        return true;
    }
    let Ok(ids) = call(app, "ListIdentities", vec![json!(account_id)]).await else {
        return false;
    };
    array(ids)
        .iter()
        .any(|id| gostrings::equal_fold(&str_of(&id["email"]), addr))
}

/// 选发件身份并返回它所在的账号。指定了身份 (id 或地址) 而 account_id 里没有时,
/// 依次到每个登录的个人账号、再到其余账号里找; 地址在多个账号里都有时取先找到的 (主登录在前)。
/// 没指定身份时与 [`pick_identity`] 相同, 用 account_id 自己的身份。
async fn find_identity(
    app: &Arc<App>,
    account_id: &str,
    want: &str,
    prefer: &[String],
) -> ToolResult<(String, Value)> {
    let first = pick_identity(app, account_id, want, prefer).await;
    let err = match first {
        Ok(id) => return Ok((account_id.to_owned(), id)),
        Err(err) if want.is_empty() => return Err(err),
        Err(err) => err,
    };
    let Ok(mut accs) = all_accounts(app).await else {
        return Err(err);
    };
    // 个人账号在前: 同一个地址既是个人身份又在共享邮箱里时, 用个人账号发。
    accs.sort_by_key(|a| a["isPersonal"].as_bool() != Some(true));
    // 地址按顺序取第一个; 身份 id 各服务器各自编号 (常常相同), 只有一个账号里有时才认, 否则要求带上 accountId。
    let mut by_id = Vec::new();
    for acc in accs {
        let acc = str_of(&acc["id"]);
        if acc == account_id {
            continue;
        }
        let Ok(ids) = call(app, "ListIdentities", vec![json!(acc)]).await else {
            continue;
        };
        for cand in array(ids) {
            if gostrings::equal_fold(&str_of(&cand["email"]), want) {
                return Ok((acc, cand));
            }
            if str_of(&cand["id"]) == want {
                by_id.push((acc.clone(), cand));
            }
        }
    }
    match by_id.len() {
        0 => Err(err),
        1 => Ok(by_id.remove(0)),
        _ => Err(fail(format!(
            "identity id {want:?} exists in several accounts; pass the accountId from list_identities"
        ))),
    }
}

/// 选发件身份: 指定的 id 或地址 > prefer 里第一个匹配的地址 > 设置里的默认身份 > 与登录地址相同的身份 > 第一个。
/// 与写信面板的规则一致。发信必须带身份, 服务器不会按账号补 From 头。
async fn pick_identity(
    app: &Arc<App>,
    account_id: &str,
    want: &str,
    prefer: &[String],
) -> ToolResult<Value> {
    let ids = array(call(app, "ListIdentities", vec![json!(account_id)]).await?);
    pick_identity_in(app, account_id, &ids, want, prefer).await
}

/// 同 [`pick_identity`], 账号的身份已经取到。
pub(super) async fn pick_identity_in(
    app: &Arc<App>,
    account_id: &str,
    ids: &[Value],
    want: &str,
    prefer: &[String],
) -> ToolResult<Value> {
    let Some(first) = ids.first() else {
        return Err(fail("this account has no sending identity"));
    };
    let email_of = |id: &Value| str_of(&id["email"]);
    if !want.is_empty() {
        return ids
            .iter()
            .find(|id| str_of(&id["id"]) == want || gostrings::equal_fold(&email_of(id), want))
            .cloned()
            .ok_or_else(|| fail(format!("identity {want:?} not found; see list_identities")));
    }
    for addr in prefer.iter().filter(|a| !a.is_empty()) {
        if let Some(id) = ids
            .iter()
            .find(|id| gostrings::equal_fold(&email_of(id), addr))
        {
            return Ok(id.clone());
        }
    }
    if let Ok(s) = call(app, "GetSettings", vec![]).await {
        let pref = str_of(&s["defaultIdentities"][account_id]);
        if !pref.is_empty()
            && let Some(id) = ids.iter().find(|id| str_of(&id["id"]) == pref)
        {
            return Ok(id.clone());
        }
    }
    let login = gostrings::to_lower(&app.username_for(account_id));
    Ok(ids
        .iter()
        .find(|id| gostrings::to_lower(&email_of(id)) == login)
        .unwrap_or(first)
        .clone())
}

/// 回复全部的抄送: 原收件人与抄送, 去掉自己的全部身份与已在收件人里的地址。没有时为 `null` (同 Go 的空切片)。
async fn reply_all_cc(app: &Arc<App>, account_id: &str, orig: &Value, to: &Value) -> Value {
    let mut skip: HashSet<String> = to
        .as_array()
        .map(|l| {
            l.iter()
                .map(|a| gostrings::to_lower(&str_of(&a["email"])))
                .collect()
        })
        .unwrap_or_default();
    if let Ok(ids) = call(app, "ListIdentities", vec![json!(account_id)]).await {
        skip.extend(
            array(ids)
                .iter()
                .map(|id| gostrings::to_lower(&str_of(&id["email"]))),
        );
    }
    skip.extend(app.own_addresses().await.iter().cloned());
    let mut out = Vec::new();
    for addr in ["to", "cc"]
        .iter()
        .flat_map(|k| orig[*k].as_array().cloned().unwrap_or_default())
    {
        let key = gostrings::to_lower(&str_of(&addr["email"]));
        if key.is_empty() || !skip.insert(key) {
            continue;
        }
        out.push(addr);
    }
    if out.is_empty() {
        Value::Null
    } else {
        Value::Array(out)
    }
}

/// 身份签名的纯文本与 HTML 形式; 只有一种时由另一种推出。
fn signature_of(id: &Value) -> (String, String) {
    let text = str_of(&id["textSignature"]).trim().to_owned();
    let html = str_of(&id["htmlSignature"]).trim().to_owned();
    match (text.is_empty(), html.is_empty()) {
        (true, true) => (String::new(), String::new()),
        (true, false) => (crate::htmltext::convert(&html), html),
        (false, true) => {
            let html = text_to_html(&text);
            (text, html)
        }
        (false, false) => (text, html),
    }
}

static RE_PREFIX: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)^re\s*:").ok());
static FWD_PREFIX: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^(fwd?|转发)\s*[:：]").ok());
static PARAGRAPH_BREAK: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\n{2,}").ok());

/// 已经带前缀的主题不再叠加, 否则长回复链会变成 Re: Re: Re:。
fn with_subject_prefix(prefix: &str, subject: &str) -> String {
    let re = if prefix == "Re:" {
        &RE_PREFIX
    } else {
        &FWD_PREFIX
    };
    if re.as_ref().is_some_and(|re| re.is_match(subject.trim())) {
        return subject.to_owned();
    }
    format!("{prefix} {subject}")
}

/// 与前端 lib/html.ts 的 textToHtml 相同: 空行分段, 段内换行为 <br>。
fn text_to_html(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let paragraphs: Vec<&str> = match PARAGRAPH_BREAK.as_ref() {
        Some(re) => re.split(&text).collect(),
        None => vec![text.as_str()],
    };
    paragraphs
        .iter()
        .map(|p| format!("<p>{}</p>", html_escape(p).replace('\n', "<br>")))
        .collect()
}

/// 同 Go 的 `html.EscapeString`。
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&#39;"),
            '"' => out.push_str("&#34;"),
            c => out.push(c),
        }
    }
    out
}

fn join_escaped(lines: &[String], sep: &str) -> String {
    lines
        .iter()
        .map(|l| html_escape(l))
        .collect::<Vec<_>>()
        .join(sep)
}

fn quote_lines(text: &str) -> String {
    text.trim_end_matches('\n')
        .replace("\r\n", "\n")
        .split('\n')
        .map(|l| format!("> {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn address_line(list: &Value) -> String {
    list.as_array()
        .map(|l| {
            l.iter()
                .map(|a| {
                    let (name, email) = (str_of(&a["name"]), str_of(&a["email"]));
                    if name.is_empty() {
                        email
                    } else {
                        format!("{name} <{email}>")
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

/// create_draft 与 add_draft_attachments 共用的附件参数。
fn attachments_schema() -> Value {
    json!({
        "description": "要附上的文件, 每项给 path 或 data 之一",
        "items": {
            "additionalProperties": false,
            "properties": {
                "data": {
                    "description": "文件内容的 base64; 拿不到 CZL Mail 所在电脑上的文件时用, 须同时给 name",
                    "type": "string"
                },
                "name": {
                    "description": "附件文件名(含扩展名); 给 path 时省略则用文件本身的名字",
                    "type": "string"
                },
                "path": {
                    "description": "运行 CZL Mail 的这台电脑上文件的绝对路径 (不收网络路径), 如 C:\\Users\\me\\Documents\\offer.pdf",
                    "type": "string"
                }
            },
            "type": "object"
        },
        "type": [
            "null",
            "array"
        ]
    })
}

pub(super) fn add(tools: &mut Vec<McpTool>) {
    tools.extend([
        tool(
            "create_draft",
            "写一封邮件存进草稿箱(新邮件、回复、回复全部或转发), 不会发出。用户在 CZL Mail 的草稿箱里打开检查后自己发送。自动附上签名, 回复与转发自动引用原文。attachments 可附上 base64 内容, 或本机文件(路径, 需用户开启「允许 AI 附上本机文件」)。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "attachments": attachments_schema(),
                    "accountId": {
                        "description": "原邮件或发件所在账号, 省略时为主登录的个人账号; 回复/转发时应与原邮件所在账号一致",
                        "type": "string"
                    },
                    "bcc": {
                        "items": {
                            "type": "string"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    },
                    "body": {
                        "description": "纯文本正文(不含签名与引用, 会自动附上); 空行分段",
                        "type": "string"
                    },
                    "cc": {
                        "description": "抄送; replyAll 时省略则自动填原收件人与抄送",
                        "items": {
                            "type": "string"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    },
                    "emailId": {
                        "description": "reply/replyAll/forward 时的原邮件 id",
                        "type": "string"
                    },
                    "identityId": {
                        "description": "发件身份 id 或地址, 省略时用默认身份; 可以是别的登录的身份(见 list_identities), 邮件就在那个身份的账号里创建",
                        "type": "string"
                    },
                    "mode": {
                        "description": "new(默认)、reply(回复发件人)、replyAll(回复全部)、forward(转发)",
                        "type": "string"
                    },
                    "subject": {
                        "description": "主题; 回复/转发时省略则用 Re:/Fwd: 加原主题",
                        "type": "string"
                    },
                    "to": {
                        "description": "收件人, 如 a@x.com 或 张三 <a@x.com>; 回复时省略则自动填原发件人",
                        "items": {
                            "type": "string"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    }
                },
                "required": [
                    "body"
                ],
                "type": "object"
            }),
            write(false, false),
            create_draft,
        ),
        tool(
            "add_draft_attachments",
            "给草稿箱里已有的草稿添加附件(base64 内容, 或本机文件路径; 本机文件需用户在 CZL Mail 里开启「允许 AI 附上本机文件」)。草稿会连同原有内容与附件另存一份并删掉旧的, 所以 draftId 会变, 之后用返回的新 id。用户正在 CZL Mail 里编辑这封草稿时, 先请他关掉写信窗口。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "description": "草稿所在账号, 省略时为主登录的个人账号",
                        "type": "string"
                    },
                    "attachments": attachments_schema(),
                    "draftId": {
                        "description": "草稿的邮件 id (create_draft 返回的 draftId, 或在草稿箱里用 list_emails 查到的 id)",
                        "type": "string"
                    }
                },
                "required": [
                    "draftId",
                    "attachments"
                ],
                "type": "object"
            }),
            write(false, false),
            add_draft_attachments,
        ),
        tool(
            "send_email",
            "直接发出一封邮件(新邮件、回复、回复全部或转发)。需要用户在 CZL Mail 里开启「允许 AI 发送邮件」; 发送前必须向用户确认收件人与内容。用户没有明确要求直接发时, 用 create_draft。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "description": "原邮件或发件所在账号, 省略时为主登录的个人账号; 回复/转发时应与原邮件所在账号一致",
                        "type": "string"
                    },
                    "bcc": {
                        "items": {
                            "type": "string"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    },
                    "body": {
                        "description": "纯文本正文(不含签名与引用, 会自动附上); 空行分段",
                        "type": "string"
                    },
                    "cc": {
                        "description": "抄送; replyAll 时省略则自动填原收件人与抄送",
                        "items": {
                            "type": "string"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    },
                    "emailId": {
                        "description": "reply/replyAll/forward 时的原邮件 id",
                        "type": "string"
                    },
                    "identityId": {
                        "description": "发件身份 id 或地址, 省略时用默认身份; 可以是别的登录的身份(见 list_identities), 邮件就在那个身份的账号里创建",
                        "type": "string"
                    },
                    "mode": {
                        "description": "new(默认)、reply(回复发件人)、replyAll(回复全部)、forward(转发)",
                        "type": "string"
                    },
                    "subject": {
                        "description": "主题; 回复/转发时省略则用 Re:/Fwd: 加原主题",
                        "type": "string"
                    },
                    "to": {
                        "description": "收件人, 如 a@x.com 或 张三 <a@x.com>; 回复时省略则自动填原发件人",
                        "items": {
                            "type": "string"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    }
                },
                "required": [
                    "body"
                ],
                "type": "object"
            }),
            outward(),
            send_email,
        ),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subject_prefix() {
        for (input, want) in [
            ("Hello", "Re: Hello"),
            ("RE: Hello", "RE: Hello"),
            ("re : x", "re : x"),
            ("Fwd: invoice", "Re: Fwd: invoice"),
        ] {
            assert_eq!(with_subject_prefix("Re:", input), want, "Re {input:?}");
        }
        assert_eq!(with_subject_prefix("Fwd:", "转发：通知"), "转发：通知");
        assert_eq!(with_subject_prefix("Fwd:", "FW: x"), "FW: x");
        assert_eq!(with_subject_prefix("Fwd:", "x"), "Fwd: x");
    }

    #[test]
    fn text_to_html_paragraphs() {
        assert_eq!(
            text_to_html("a<b>\nline2\n\n\npara2"),
            "<p>a&lt;b&gt;<br>line2</p><p>para2</p>"
        );
        assert_eq!(html_escape(r#"'"&"#), "&#39;&#34;&amp;");
    }

    #[test]
    fn quoting_helpers() {
        assert_eq!(quote_lines("a\r\nb\n\n"), "> a\n> b");
        assert_eq!(
            address_line(&json!([{"name": "张三", "email": "a@x.test"}, {"email": "b@x.test"}])),
            "张三 <a@x.test>, b@x.test"
        );
        assert_eq!(
            reply_from_candidates(
                &json!({"to": [{"email": "me@x.test"}], "from": [{"email": "f@x.test"}]})
            ),
            vec!["me@x.test", "f@x.test"]
        );
    }

    #[test]
    fn signature_forms() {
        assert_eq!(
            signature_of(&json!({"textSignature": " Bob ", "htmlSignature": ""})),
            ("Bob".to_owned(), "<p>Bob</p>".to_owned())
        );
        assert_eq!(
            signature_of(&json!({"textSignature": "", "htmlSignature": ""})),
            (String::new(), String::new())
        );
    }
}
