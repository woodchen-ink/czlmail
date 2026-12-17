//! API 请求: 方法调用的分派与各方法的实现。

use std::collections::HashMap;
use std::sync::Arc;

use jiff::Timestamp;
use serde::ser::{Serialize, SerializeSeq, Serializer};
use serde_json::{Map, Value, json};

use super::Call;
use super::state::{Shared, State, body_text, is_true, mailboxes_of, preview};

/// 一个方法调用或响应: `[name, args, callId]`。
pub(super) struct Invocation {
    name: String,
    args: Map<String, Value>,
    call_id: String,
}

impl Serialize for Invocation {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut seq = s.serialize_seq(Some(3))?;
        seq.serialize_element(&self.name)?;
        seq.serialize_element(&self.args)?;
        seq.serialize_element(&self.call_id)?;
        seq.end()
    }
}

/// JMAP 方法级错误的类型。
type MethodError = &'static str;

/// 请求体不是 JMAP 请求。
pub(super) struct BadRequest(pub(super) String);

/// 处理一次 API 请求, 返回响应体。
pub(super) async fn handle(
    shared: &Arc<Shared>,
    user: usize,
    body: &[u8],
) -> Result<Value, BadRequest> {
    let req: Value = serde_json::from_slice(body).map_err(|e| BadRequest(e.to_string()))?;
    let calls = match req.get("methodCalls") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(calls)) => calls.clone(),
        Some(_) => return Err(BadRequest("methodCalls is not an array".into())),
    };
    let user_name = shared.lock().user(user).name.clone();
    let mut ex = Exchange {
        shared: Arc::clone(shared),
        user,
        user_name,
        responses: Vec::new(),
        created: HashMap::new(),
        touched: Vec::new(),
    };
    for raw in calls {
        let Some([name, args, call_id]) = raw
            .as_array()
            .and_then(|t| <&[Value; 3]>::try_from(t.as_slice()).ok())
        else {
            return Err(BadRequest("bad invocation".into()));
        };
        let inv = Invocation {
            name: name.as_str().unwrap_or_default().to_owned(),
            args: args.as_object().cloned().unwrap_or_default(),
            call_id: call_id.as_str().unwrap_or_default().to_owned(),
        };
        ex.run(inv, args.clone()).await;
    }
    let state = shared.lock().session_gen.to_string();
    Ok(json!({"methodResponses": ex.responses, "sessionState": state}))
}

/// 一次 API 请求的处理过程: 已有的响应 (供结果引用) 与本请求里新建对象的 id (供 "#创建 id" 引用)。
struct Exchange {
    shared: Arc<Shared>,
    user: usize,
    user_name: String,
    responses: Vec<Invocation>,
    created: HashMap<String, String>,
    touched: Vec<usize>,
}

impl Exchange {
    async fn run(&mut self, mut inv: Invocation, raw_args: Value) {
        if let Err(err) = self.resolve_refs(&mut inv.args) {
            self.fail(&inv, err);
            return;
        }
        let acc_id = string_arg(&inv.args, "accountId");
        let call = Call {
            user: self.user_name.clone(),
            method: inv.name.clone(),
            account_id: acc_id.clone(),
            args: raw_args,
        };
        let hook = {
            let mut st = self.shared.lock();
            st.calls.push(call.clone());
            st.on_method.clone()
        };
        if let Some(hook) = hook {
            hook(call).await;
        }

        let (typ, method) = inv.name.split_once('/').unwrap_or((inv.name.as_str(), ""));
        let (typ, method) = (typ.to_owned(), method.to_owned());
        let mut extra = Vec::new();
        let shared = Arc::clone(&self.shared);
        let mut st = shared.lock();
        let acc = st.account_for(self.user, &acc_id);
        let unavailable = acc
            .and_then(|a| st.account_list.get(a))
            .and_then(|a| a.unavailable.clone())
            .filter(|_| typ != "PushSubscription");
        let supported = acc
            .and_then(|a| st.account_list.get(a))
            .is_none_or(|a| a.supports(&typ));
        let result = if acc.is_none() && !inv.name.starts_with("Principal/") {
            Err("accountNotFound")
        } else if let Some(up) = unavailable {
            drop(st);
            let mut args = Map::new();
            args.insert("type".into(), "serverUnavailable".into());
            args.insert("czlUpstream".into(), up);
            self.responses.push(Invocation {
                name: "error".into(),
                args,
                call_id: inv.call_id,
            });
            return;
        } else if !supported {
            Err("unknownMethod")
        } else {
            self.dispatch(&mut st, acc, &typ, &method, &inv.args, &mut extra)
        };
        drop(st);
        match result {
            Err(err) => self.fail(&inv, err),
            Ok(res) => {
                self.responses.push(Invocation {
                    name: inv.name,
                    args: res,
                    call_id: inv.call_id.clone(),
                });
                for mut e in extra {
                    e.call_id.clone_from(&inv.call_id);
                    self.responses.push(e);
                }
            }
        }
        for acc in std::mem::take(&mut self.touched) {
            self.shared.changed(acc);
        }
    }

    fn fail(&mut self, inv: &Invocation, typ: MethodError) {
        let mut args = Map::new();
        args.insert("type".into(), typ.into());
        self.responses.push(Invocation {
            name: "error".into(),
            args,
            call_id: inv.call_id.clone(),
        });
    }

    /// 把 `"#属性": ResultReference` 换成前面响应里取出的值 (RFC 8620 3.7)。
    fn resolve_refs(&self, args: &mut Map<String, Value>) -> Result<(), MethodError> {
        let refs: Vec<String> = args
            .keys()
            .filter(|k| k.starts_with('#'))
            .cloned()
            .collect();
        for key in refs {
            let reference = args.get(&key).cloned().unwrap_or_default();
            let result_of = reference
                .get("resultOf")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let ref_name = reference
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let path = reference
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let found = self
                .responses
                .iter()
                .find(|r| r.call_id == result_of && r.name == ref_name)
                .ok_or("invalidResultReference")?;
            let parts: Vec<&str> = path.strip_prefix('/').unwrap_or(path).split('/').collect();
            let val = pointer(&Value::Object(found.args.clone()), &parts)
                .ok_or("invalidResultReference")?;
            args.remove(&key);
            args.insert(key.trim_start_matches('#').to_owned(), val);
        }
        Ok(())
    }

    fn dispatch(
        &mut self,
        st: &mut State,
        acc: Option<usize>,
        typ: &str,
        method: &str,
        args: &Map<String, Value>,
        extra: &mut Vec<Invocation>,
    ) -> Result<Map<String, Value>, MethodError> {
        if typ == "Principal" && method == "get" {
            let mut res = Map::new();
            res.insert(
                "accountId".into(),
                args.get("accountId").cloned().unwrap_or_default(),
            );
            res.insert("state".into(), "0".into());
            res.insert("list".into(), json!([]));
            res.insert("notFound".into(), json!([]));
            return Ok(res);
        }
        let Some(acc) = acc else {
            return Err("accountNotFound");
        };
        if typ == "VacationResponse" && st.account(acc).get(typ, "singleton").is_none() {
            st.account(acc).put(
                typ,
                "singleton",
                object(json!({
                    "isEnabled": false, "fromDate": null, "toDate": null, "subject": null,
                    "textBody": null, "htmlBody": null,
                })),
            );
        }
        match (typ, method) {
            ("Email", "query") => Ok(query_emails(st, acc, args)),
            ("Email", "set") => self.set(st, acc, typ, args),
            ("Email", "import") => Ok(self.import_emails(st, acc, args)),
            ("EmailSubmission", "set") => self.submit(st, acc, args, extra),
            ("EmailSubmission", "query") => {
                let a = st.account(acc);
                Ok(object(json!({
                    "accountId": a.id, "queryState": a.state_of(typ), "ids": [], "position": 0,
                    "total": 0, "canCalculateChanges": false,
                })))
            }
            ("SieveScript", "validate") => Ok(object(
                json!({"accountId": st.account(acc).id, "error": null}),
            )),
            ("CalendarEvent", "parse") => {
                let a = st.account(acc);
                if !a.caps.iter().any(|c| c == super::CALENDARS_PARSE) {
                    return Err("unknownMethod");
                }
                Ok(parse_events(st, acc, args))
            }
            (_, "get") => Ok(get_objects(st, acc, typ, args)),
            (_, "changes") => changes(st, acc, typ, args),
            (_, "query") => Ok(query_objects(st, acc, typ, args)),
            (_, "set") => self.set(st, acc, typ, args),
            _ => Err("unknownMethod"),
        }
    }

    /// 通用的 /set: create / update (补丁, 支持 "a/b" 路径) / destroy。Email 额外维护邮箱计数。
    fn set(
        &mut self,
        st: &mut State,
        acc: usize,
        typ: &str,
        args: &Map<String, Value>,
    ) -> Result<Map<String, Value>, MethodError> {
        let old_state = st.account(acc).state_of(typ);
        if let Some(want) = args.get("ifInState").and_then(Value::as_str)
            && want != old_state
        {
            return Err("stateMismatch");
        }
        let (mut created, mut not_created) = (Map::new(), Map::new());
        let (mut updated, mut not_updated) = (Map::new(), Map::new());
        let (mut destroyed, mut not_destroyed) = (Vec::<Value>::new(), Map::new());

        if let Some(create) = args.get("create").and_then(Value::as_object) {
            for (cid, raw) in create {
                let Some(obj) = raw.as_object() else {
                    not_created.insert(cid.clone(), json!({"type": "invalidArguments"}));
                    continue;
                };
                let prefix = typ.get(..1).unwrap_or_default().to_lowercase();
                let id = st.new_id(acc, &prefix);
                let mut obj = obj.clone();
                if typ == "Email" {
                    // 同真实服务器: 回复 (In-Reply-To 指向已有邮件的 Message-ID) 归入那封邮件的会话。
                    if !obj.contains_key("threadId")
                        && let Some(thread) = replied_thread(st.account(acc), &obj)
                    {
                        obj.insert("threadId".into(), thread.into());
                    }
                    obj = new_email(&id, obj);
                }
                if typ == "FileNode" {
                    // 同 Stalwart: 文件的大小由服务器按 blob 算, 客户端不发。
                    let acc_id = st.account(acc).id.clone();
                    let size = obj
                        .get("blobId")
                        .and_then(Value::as_str)
                        .and_then(|b| st.blobs.get(&format!("{acc_id}/{b}")))
                        .map(Vec::len);
                    if let Some(size) = size {
                        obj.entry("size").or_insert_with(|| size.into());
                    }
                }
                let a = st.account(acc);
                a.put(typ, &id, obj);
                let mut info = Map::new();
                info.insert("id".into(), id.clone().into());
                if typ == "Email"
                    && let Some(obj) = a.get(typ, &id)
                {
                    let boxes = mailboxes_of(obj);
                    for k in ["blobId", "threadId", "size"] {
                        info.insert(k.into(), obj.get(k).cloned().unwrap_or_default());
                    }
                    a.touch_mailboxes(&boxes);
                }
                self.created.insert(cid.clone(), id);
                created.insert(cid.clone(), info.into());
            }
        }
        if let Some(update) = args.get("update").and_then(Value::as_object) {
            for (raw_id, patch) in update {
                let id = self.reference(raw_id);
                let a = st.account(acc);
                let Some(obj) = a.get_mut(typ, &id) else {
                    not_updated.insert(raw_id.clone(), json!({"type": "notFound"}));
                    continue;
                };
                let mut boxes = mailboxes_of(obj);
                if let Some(patch) = patch.as_object() {
                    apply_patch(obj, patch);
                }
                boxes.extend(mailboxes_of(obj));
                a.touch(typ, &id);
                if typ == "Email" {
                    a.touch_mailboxes(&boxes);
                }
                updated.insert(id, Value::Null);
            }
        }
        if let Some(destroy) = args.get("destroy").and_then(Value::as_array) {
            for raw in destroy {
                let Some(raw) = raw.as_str() else { continue };
                let id = self.reference(raw);
                let a = st.account(acc);
                let Some(obj) = a.get(typ, &id) else {
                    not_destroyed.insert(id, json!({"type": "notFound"}));
                    continue;
                };
                let boxes = mailboxes_of(obj);
                a.destroy(typ, &id);
                if typ == "Email" {
                    a.touch_mailboxes(&boxes);
                }
                destroyed.push(id.into());
            }
        }
        if created.len() + updated.len() + destroyed.len() > 0 {
            self.touched.push(acc);
        }
        let a = st.account(acc);
        Ok(object(json!({
            "accountId": a.id, "oldState": old_state, "newState": a.state_of(typ),
            "created": created, "notCreated": not_created, "updated": updated, "notUpdated": not_updated,
            "destroyed": destroyed, "notDestroyed": not_destroyed,
        })))
    }

    /// 把 "#创建 id" 换成本请求里新建对象的 id。
    fn reference(&self, id: &str) -> String {
        id.strip_prefix('#')
            .and_then(|cid| self.created.get(cid))
            .cloned()
            .unwrap_or_else(|| id.to_owned())
    }

    fn import_emails(
        &mut self,
        st: &mut State,
        acc: usize,
        args: &Map<String, Value>,
    ) -> Map<String, Value> {
        let mut created = Map::new();
        if let Some(emails) = args.get("emails").and_then(Value::as_object) {
            for (cid, spec) in emails {
                let id = st.new_id(acc, "m");
                let mut obj = Map::new();
                obj.insert(
                    "mailboxIds".into(),
                    spec.get("mailboxIds").cloned().unwrap_or_default(),
                );
                obj.insert(
                    "keywords".into(),
                    spec.get("keywords").cloned().unwrap_or_default(),
                );
                obj.insert("subject".into(), "(imported)".into());
                let obj = new_email(&id, obj);
                let boxes = mailboxes_of(&obj);
                let mut info = Map::new();
                info.insert("id".into(), id.clone().into());
                for k in ["blobId", "threadId", "size"] {
                    info.insert(k.into(), obj.get(k).cloned().unwrap_or_default());
                }
                let a = st.account(acc);
                a.put("Email", &id, obj);
                a.touch_mailboxes(&boxes);
                self.created.insert(cid.clone(), id);
                created.insert(cid.clone(), info.into());
            }
        }
        if !created.is_empty() {
            self.touched.push(acc);
        }
        let a = st.account(acc);
        object(json!({
            "accountId": a.id, "oldState": null, "newState": a.state_of("Email"),
            "created": created, "notCreated": {},
        }))
    }

    /// EmailSubmission/set 的 create: 记下发出的邮件, 再按 onSuccessUpdateEmail / onSuccessDestroyEmail
    /// 改原邮件, 并像 RFC 8621 7.5 那样追加一个隐式的 Email/set 响应。
    fn submit(
        &mut self,
        st: &mut State,
        acc: usize,
        args: &Map<String, Value>,
        extra: &mut Vec<Invocation>,
    ) -> Result<Map<String, Value>, MethodError> {
        let (mut created, mut not_created) = (Map::new(), Map::new());
        let mut sub_by_cid: HashMap<String, String> = HashMap::new();
        if let Some(create) = args.get("create").and_then(Value::as_object) {
            for (cid, spec) in create {
                let spec = spec.as_object().cloned().unwrap_or_default();
                let email_id = self.reference(&string_arg(&spec, "emailId"));
                let identity_id = string_arg(&spec, "identityId");
                let Some(m) = st.account(acc).get("Email", &email_id).cloned() else {
                    not_created.insert(
                        cid.clone(),
                        json!({"type": "invalidProperties", "description": "email not found"}),
                    );
                    continue;
                };
                if st.account(acc).get("Identity", &identity_id).is_none() {
                    not_created.insert(
                        cid.clone(),
                        json!({"type": "invalidProperties", "description": "identity not found"}),
                    );
                    continue;
                }
                let id = st.new_id(acc, "sub");
                st.account(acc).put(
                    "EmailSubmission",
                    &id,
                    object(json!({"identityId": identity_id, "emailId": email_id, "undoStatus": "final"})),
                );
                sub_by_cid.insert(cid.clone(), id.clone());
                self.created.insert(cid.clone(), id.clone());
                created.insert(cid.clone(), json!({"id": id, "undoStatus": "final"}));
                let account_id = st.account(acc).id.clone();
                st.submissions.push(super::Sent {
                    user: self.user_name.clone(),
                    account_id,
                    identity_id,
                    email_id,
                    subject: m
                        .get("subject")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    from: addresses(m.get("from")),
                    to: addresses(m.get("to")),
                });
            }
        }
        let mut updated = Map::new();
        if let Some(update) = args.get("update").and_then(Value::as_object) {
            for id in update.keys() {
                updated.insert(id.clone(), Value::Null);
            }
        }
        let a = st.account(acc);
        let res = object(json!({
            "accountId": a.id, "oldState": null, "newState": a.state_of("EmailSubmission"),
            "created": created, "notCreated": not_created, "updated": updated, "notUpdated": {},
            "destroyed": [], "notDestroyed": {},
        }));

        let on_update = args
            .get("onSuccessUpdateEmail")
            .and_then(Value::as_object)
            .filter(|m| !m.is_empty());
        let on_destroy = args
            .get("onSuccessDestroyEmail")
            .and_then(Value::as_array)
            .filter(|l| !l.is_empty());
        if on_update.is_none() && on_destroy.is_none() {
            return Ok(res);
        }
        let email_for = |st: &mut State, reference: &str| -> String {
            let sub_id = match reference.strip_prefix('#') {
                Some(cid) => sub_by_cid.get(cid).cloned().unwrap_or_default(),
                None => reference.to_owned(),
            };
            st.account(acc)
                .get("EmailSubmission", &sub_id)
                .and_then(|sub| sub.get("emailId"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let mut set = Map::new();
        set.insert("accountId".into(), st.account(acc).id.clone().into());
        if let Some(on_update) = on_update {
            let mut upd = Map::new();
            for (reference, patch) in on_update {
                let id = email_for(st, reference);
                if !id.is_empty() {
                    upd.insert(id, patch.clone());
                }
            }
            set.insert("update".into(), upd.into());
        }
        if let Some(on_destroy) = on_destroy {
            let ids: Vec<Value> = on_destroy
                .iter()
                .filter_map(Value::as_str)
                .map(|r| email_for(st, r))
                .filter(|id| !id.is_empty())
                .map(Value::from)
                .collect();
            set.insert("destroy".into(), ids.into());
        }
        let email_res = self.set(st, acc, "Email", &set).unwrap_or_default();
        extra.push(Invocation {
            name: "Email/set".into(),
            args: email_res,
            call_id: String::new(),
        });
        Ok(res)
    }
}

/// CalendarEvent/parse: 把 blob 里的 iCalendar 转成 JSCalendar。只认邀请里常见的几项
/// (UID、SUMMARY、LOCATION、UTC 的 DTSTART / DTEND、ORGANIZER、ATTENDEE), 够界面显示邀请横幅。
fn parse_events(st: &mut State, acc: usize, args: &Map<String, Value>) -> Map<String, Value> {
    let acc_id = st.account(acc).id.clone();
    let (mut parsed, mut not_parsable, mut not_found) = (Map::new(), Vec::new(), Vec::new());
    for blob in args
        .get("blobIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let Some(data) = st.blobs.get(&format!("{acc_id}/{blob}")) else {
            not_found.push(Value::from(blob));
            continue;
        };
        let events = ical_events(&String::from_utf8_lossy(data));
        if events.is_empty() {
            not_parsable.push(Value::from(blob));
        } else {
            parsed.insert(blob.to_owned(), events.into());
        }
    }
    object(json!({
        "accountId": acc_id, "parsed": parsed, "notParsable": not_parsable, "notFound": not_found,
    }))
}

/// iCalendar 的 UTC 时间: 墙上时间文本与 Unix 秒。
type IcalTime = (String, i64);

fn ical_events(text: &str) -> Vec<Value> {
    // 折行: 以空格或制表符开头的行接到上一行。
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.trim_end_matches('\r');
        match (raw.strip_prefix([' ', '\t']), lines.last_mut()) {
            (Some(rest), Some(last)) => last.push_str(rest),
            _ => lines.push(raw.to_owned()),
        }
    }
    // "20261218T060000Z" -> ("2026-12-18T06:00:00", 秒)
    let utc = |v: &str| -> Option<IcalTime> {
        let d = v.strip_suffix('Z')?;
        let (date, time) = d.split_once('T')?;
        let civil = format!(
            "{}-{}-{}T{}:{}:{}",
            date.get(..4)?,
            date.get(4..6)?,
            date.get(6..8)?,
            time.get(..2)?,
            time.get(2..4)?,
            time.get(4..6)?
        );
        let ts: Timestamp = format!("{civil}Z").parse().ok()?;
        Some((civil, ts.as_second()))
    };
    let mut out = Vec::new();
    let mut cur: Option<Map<String, Value>> = None;
    let mut times: (Option<IcalTime>, Option<IcalTime>) = (None, None);
    let mut participants = Map::new();
    for line in &lines {
        let Some((head, value)) = line.split_once(':') else {
            continue;
        };
        let name = head.split(';').next().unwrap_or_default().to_uppercase();
        match (name.as_str(), cur.as_mut()) {
            ("BEGIN", None) if value.eq_ignore_ascii_case("VEVENT") => {
                cur = Some(object(json!({"@type": "Event", "timeZone": "Etc/UTC"})));
                times = (None, None);
                participants = Map::new();
            }
            ("END", Some(ev)) if value.eq_ignore_ascii_case("VEVENT") => {
                if let Some((start, from)) = &times.0 {
                    ev.insert("start".into(), start.clone().into());
                    if let Some((_, to)) = &times.1 {
                        ev.insert("duration".into(), format!("PT{}S", to - from).into());
                    }
                }
                if !participants.is_empty() {
                    ev.insert("participants".into(), participants.clone().into());
                }
                out.push(Value::Object(ev.clone()));
                cur = None;
            }
            ("UID", Some(ev)) => {
                ev.insert("uid".into(), value.into());
            }
            ("SUMMARY", Some(ev)) => {
                ev.insert("title".into(), value.into());
            }
            ("DTSTART", Some(_)) => times.0 = utc(value),
            ("DTEND", Some(_)) => times.1 = utc(value),
            ("ORGANIZER" | "ATTENDEE", Some(_)) => {
                let email = value
                    .strip_prefix("mailto:")
                    .or_else(|| value.strip_prefix("MAILTO:"))
                    .unwrap_or(value);
                let owner = name == "ORGANIZER";
                let status = head
                    .split(';')
                    .find_map(|p| p.strip_prefix("PARTSTAT="))
                    .unwrap_or("needs-action")
                    .to_lowercase();
                let key = format!("p{}", participants.len() + 1);
                let roles = if owner {
                    json!({"owner": true})
                } else {
                    json!({"attendee": true})
                };
                participants.insert(
                    key,
                    json!({"@type": "Participant", "email": email, "sendTo": {"imip": format!("mailto:{email}")},
                           "roles": roles, "participationStatus": if owner { "accepted".to_owned() } else { status }}),
                );
            }
            _ => {}
        }
    }
    out
}

fn get_objects(
    st: &mut State,
    acc: usize,
    typ: &str,
    args: &Map<String, Value>,
) -> Map<String, Value> {
    let a = st.account(acc);
    let view = |m: &Map<String, Value>| -> Value {
        if typ == "Mailbox" {
            a.mailbox_view(m).into()
        } else {
            m.clone().into()
        }
    };
    let objs = a.types.get(typ).map(|c| &c.objs);
    let mut list = Vec::new();
    let mut not_found = Vec::new();
    if let Some(ids) = args.get("ids").and_then(Value::as_array) {
        for raw in ids {
            let id = raw.as_str().unwrap_or_default();
            match objs.and_then(|o| o.get(id)) {
                Some(o) => list.push(view(&o.data)),
                None => not_found.push(Value::from(id)),
            }
        }
    } else {
        list.extend(
            objs.into_iter()
                .flat_map(|o| o.values())
                .map(|o| view(&o.data)),
        );
    }
    object(
        json!({"accountId": a.id, "state": a.state_of(typ), "list": list, "notFound": not_found}),
    )
}

fn changes(
    st: &mut State,
    acc: usize,
    typ: &str,
    args: &Map<String, Value>,
) -> Result<Map<String, Value>, MethodError> {
    let a = st.account(acc);
    let since_raw = string_arg(args, "sinceState");
    let since: i64 = since_raw.parse().map_err(|_| "cannotCalculateChanges")?;
    if since > a.stamp || since < 0 {
        return Err("cannotCalculateChanges");
    }
    let (mut created, mut updated, mut destroyed) = (Vec::new(), Vec::new(), Vec::new());
    if let Some(c) = a.types.get(typ) {
        for (id, o) in &c.objs {
            if o.created > since {
                created.push(id.clone());
            } else if o.updated > since {
                updated.push(id.clone());
            }
        }
        for (id, (born, died)) in &c.gone {
            if *born <= since && *died > since {
                destroyed.push(id.clone());
            }
        }
    }
    let mut res = object(json!({
        "accountId": a.id, "oldState": since_raw, "newState": a.state_of(typ),
        "hasMoreChanges": false, "created": created, "updated": updated, "destroyed": destroyed,
    }));
    if typ == "Mailbox" {
        res.insert("updatedProperties".into(), Value::Null);
    }
    Ok(res)
}

/// 通用的 /query: 过滤条件里的标量属性按相等比较, 其余条件忽略; 按 id 排序。
fn query_objects(
    st: &mut State,
    acc: usize,
    typ: &str,
    args: &Map<String, Value>,
) -> Map<String, Value> {
    let a = st.account(acc);
    let filter = args.get("filter").and_then(Value::as_object);
    let ids: Vec<Value> = a
        .types
        .get(typ)
        .into_iter()
        .flat_map(|c| c.objs.iter())
        .filter(|(_, o)| filter.is_none_or(|f| match_scalars(&o.data, f)))
        .map(|(id, _)| Value::from(id.as_str()))
        .collect();
    object(json!({
        "accountId": a.id, "queryState": a.state_of(typ), "canCalculateChanges": false,
        "position": 0, "total": ids.len(), "ids": ids,
    }))
}

/// 标量条件按相等比较。数字按 JSON 数值比较 (Go 版里测试代码放进去的整数与客户端发来的
/// float64 永远不等, 这里相等; 客户端发来的对象两边一致)。
fn match_scalars(obj: &Map<String, Value>, filter: &Map<String, Value>) -> bool {
    filter.iter().all(|(k, want)| match want {
        Value::String(_) | Value::Bool(_) | Value::Null => {
            obj.get(k).unwrap_or(&Value::Null) == want
        }
        Value::Number(n) => obj
            .get(k)
            .and_then(Value::as_f64)
            .is_some_and(|v| Some(v) == n.as_f64()),
        _ => true,
    })
}

fn query_emails(st: &mut State, acc: usize, args: &Map<String, Value>) -> Map<String, Value> {
    let a = st.account(acc);
    let filter = args.get("filter").and_then(Value::as_object);
    let mut hits: Vec<(&str, &str)> = a
        .emails()
        .filter(|(_, o)| email_matches(&o.data, filter))
        .map(|(id, o)| {
            let at = o
                .data
                .get("receivedAt")
                .and_then(Value::as_str)
                .unwrap_or_default();
            (id.as_str(), at)
        })
        .collect();
    let asc = args
        .get("sort")
        .and_then(Value::as_array)
        .and_then(|s| s.first())
        .and_then(|c| c.get("isAscending"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    hits.sort_by(|x, y| {
        let by_time = if asc { x.1.cmp(y.1) } else { y.1.cmp(x.1) };
        by_time.then_with(|| x.0.cmp(y.0))
    });
    let len = hits.len();
    let mut pos = num_arg(args, "position");
    if pos < 0 {
        pos = (len as i64 + pos).max(0);
    }
    let pos = usize::try_from(pos).unwrap_or(0).min(len);
    let limit = num_arg(args, "limit");
    let end = if limit > 0 {
        pos.saturating_add(usize::try_from(limit).unwrap_or(usize::MAX))
            .min(len)
    } else {
        len
    };
    let ids: Vec<Value> = hits
        .get(pos..end)
        .unwrap_or_default()
        .iter()
        .map(|(id, _)| Value::from(*id))
        .collect();
    let mut res = object(json!({
        "accountId": a.id, "queryState": a.state_of("Email"), "canCalculateChanges": false,
        "position": pos, "ids": ids,
    }));
    if args
        .get("calculateTotal")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        res.insert("total".into(), len.into());
    }
    res
}

/// 客户端用到的 Email/query 条件: 邮箱、关键字、文本 (主题/发件人/收件人/抄送/正文包含)、AND/OR/NOT。
fn email_matches(m: &Map<String, Value>, f: Option<&Map<String, Value>>) -> bool {
    let Some(f) = f else { return true };
    if let Some(op) = f.get("operator").and_then(Value::as_str) {
        let conds: Vec<Option<&Map<String, Value>>> = f
            .get("conditions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(Value::as_object)
            .collect();
        match op {
            "AND" => return conds.iter().all(|c| email_matches(m, *c)),
            "OR" => return conds.iter().any(|c| email_matches(m, *c)),
            "NOT" => return !conds.iter().any(|c| email_matches(m, *c)),
            _ => {}
        }
    }
    let boxes = m.get("mailboxIds").and_then(Value::as_object);
    let in_box = |id: &str| is_true(boxes.and_then(|b| b.get(id)));
    let has_kw = |k: &str| is_true(m.get("keywords").and_then(|kw| kw.get(k)));
    if let Some(v) = f.get("inMailbox").and_then(Value::as_str)
        && !in_box(v)
    {
        return false;
    }
    if let Some(list) = f.get("inMailboxOtherThan").and_then(Value::as_array) {
        let count = boxes.map_or(0, Map::len);
        for b in list {
            if in_box(b.as_str().unwrap_or_default()) && count == 1 {
                return false;
            }
        }
    }
    if let Some(v) = f.get("hasKeyword").and_then(Value::as_str)
        && !has_kw(v)
    {
        return false;
    }
    if let Some(v) = f.get("notKeyword").and_then(Value::as_str)
        && has_kw(v)
    {
        return false;
    }
    let subject = m.get("subject").and_then(Value::as_str).unwrap_or_default();
    let json_of =
        |k: &str| serde_json::to_string(m.get(k).unwrap_or(&Value::Null)).unwrap_or_default();
    let (from, to, cc) = (json_of("from"), json_of("to"), json_of("cc"));
    let contains = |hay: &str, needle: &str| hay.to_lowercase().contains(&needle.to_lowercase());
    let text_checks: [(&str, String); 6] = [
        ("subject", subject.to_owned()),
        ("from", from.clone()),
        ("to", to.clone()),
        ("cc", cc),
        ("body", body_text(m)),
        ("text", format!("{subject}{from}{to}{}", body_text(m))),
    ];
    text_checks.iter().all(|(key, hay)| {
        f.get(*key)
            .and_then(Value::as_str)
            .is_none_or(|needle| contains(hay, needle))
    })
}

/// 新邮件的 In-Reply-To 指向的那封邮件所在的会话; 没有这样的邮件时为 `None`。
fn replied_thread(
    account: &mut super::state::AccountData,
    obj: &Map<String, Value>,
) -> Option<String> {
    let ids = |v: Option<&Value>| -> Vec<String> {
        v.and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim_matches(|c| c == '<' || c == '>').to_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    let wanted = ids(obj.get("inReplyTo"));
    if wanted.is_empty() {
        return None;
    }
    account.coll("Email").objs.values().find_map(|o| {
        let own = ids(o.data.get("messageId"));
        if !own.iter().any(|m| wanted.contains(m)) {
            return None;
        }
        o.data
            .get("threadId")
            .and_then(Value::as_str)
            .map(str::to_owned)
    })
}

/// 客户端新建的邮件 (草稿、发信) 补上服务器生成的属性。
pub(super) fn new_email(id: &str, mut obj: Map<String, Value>) -> Map<String, Value> {
    let now = Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string();
    obj.insert("blobId".into(), format!("{id}-raw").into());
    obj.entry("threadId")
        .or_insert_with(|| format!("t{id}").into());
    obj.entry("receivedAt")
        .or_insert_with(|| now.clone().into());
    obj.entry("sentAt").or_insert_with(|| now.into());
    for k in ["keywords", "mailboxIds"] {
        if !obj.get(k).is_some_and(Value::is_object) {
            obj.insert(k.into(), json!({}));
        }
    }
    for k in ["from", "to", "cc", "bcc", "replyTo"] {
        if !obj.get(k).is_some_and(Value::is_array) {
            obj.insert(k.into(), json!([]));
        }
    }
    let text = body_text(&obj);
    obj.insert("size".into(), text.len().into());
    obj.insert("preview".into(), preview(&text).into());
    obj.insert("messageId".into(), json!([format!("{id}@jmaptest")]));
    obj.entry("hasAttachment").or_insert(Value::Bool(false));
    obj.entry("bodyStructure")
        .or_insert_with(|| json!({"partId": "1", "type": "text/plain"}));
    obj.entry("attachments").or_insert_with(|| json!([]));
    obj
}

/// 应用 PatchObject: 键是 JSON Pointer (省略开头的 "/"), 值为 null 表示删除。
fn apply_patch(obj: &mut Map<String, Value>, patch: &Map<String, Value>) {
    for (path, v) in patch {
        let parts: Vec<&str> = path.split('/').collect();
        if let Some((last, parents)) = parts.split_last() {
            // 顶层属性写 null 就是 null, 只有路径里的 null 是删除。
            let delete = v.is_null() && !parents.is_empty();
            set_path(obj, parents, last, v, delete);
        }
    }
}

/// 沿路径往下走 (不是对象的中间节点换成空对象), 在末端写入或删除。
fn set_path(obj: &mut Map<String, Value>, parents: &[&str], last: &str, v: &Value, delete: bool) {
    match parents.split_first() {
        None if delete => {
            obj.remove(last);
        }
        None => {
            obj.insert(last.to_owned(), v.clone());
        }
        Some((p, rest)) => {
            let slot = obj.entry(*p).or_insert(Value::Null);
            if !slot.is_object() {
                *slot = Value::Object(Map::new());
            }
            if let Value::Object(next) = slot {
                set_path(next, rest, last, v, delete);
            }
        }
    }
}

/// 取 JSON Pointer 指向的值, "*" 展开数组。
fn pointer(v: &Value, path: &[&str]) -> Option<Value> {
    let Some((head, rest)) = path.split_first() else {
        return Some(v.clone());
    };
    if path == [""] {
        return Some(v.clone());
    }
    match v {
        Value::Object(m) => pointer(m.get(*head)?, rest),
        Value::Array(items) if *head != "*" => {
            let i: usize = head.parse().ok()?;
            pointer(items.get(i)?, rest)
        }
        Value::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                match pointer(item, rest)? {
                    Value::Array(arr) => out.extend(arr),
                    got => out.push(got),
                }
            }
            Some(Value::Array(out))
        }
        _ => None,
    }
}

fn addresses(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("email").and_then(Value::as_str))
        .map(str::to_owned)
        .collect()
}

fn string_arg(m: &Map<String, Value>, k: &str) -> String {
    m.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// 数字参数, 取整 (Go 版 `int(float64)`)。
fn num_arg(m: &Map<String, Value>, k: &str) -> i64 {
    m.get(k).and_then(Value::as_f64).map_or(0, |f| f as i64)
}

/// `json!({...})` 的对象部分。
pub(super) fn object(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}
