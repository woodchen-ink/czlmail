//! FileNode 草案中途改过属性名, 两种服务器都在用:
//!
//!   - 旧写法 (draft ≤ -14, Stalwart 0.16): 节点种类 nodeType 可省略 (没有 blobId 即目录), 媒体类型叫 type
//!   - 新写法 (draft -17 起, Stalwart 1.x): 节点种类 @type ("File" / "Directory") 创建时必填, 媒体类型改名 mediaType;
//!     发 type 会被拒 (invalidProperties)
//!
//! 调用方一律按旧写法组织对象, 发送前由 [`adapt_file_node_write`] 按服务器转换, 不在各处分支。

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::{Syncer, lock};
use crate::jmap::{SetError, capability, set_error};

/// FileNode/set 的 create (创建 id → 对象) 与 update (节点 id → 补丁)。
pub(super) type Creates = Map<String, Value>;
pub(super) type Updates = BTreeMap<String, Map<String, Value>>;

impl Syncer {
    /// 该账号的服务器是否用新写法。结论缓存在 file_schema。
    pub(super) async fn file_schema_typed(&self, account_id: &str) -> bool {
        if let Some(typed) = lock(&self.file_schema).get(account_id).copied() {
            return typed;
        }
        let (typed, known) = self.detect_file_schema(account_id).await;
        if known {
            lock(&self.file_schema).insert(account_id.to_owned(), typed);
        }
        typed
    }

    pub(super) fn remember_file_schema(&self, account_id: &str, typed: bool) {
        lock(&self.file_schema).insert(account_id.to_owned(), typed);
    }

    /// 先看能力对象 (新草案声明 supportedNodeTypes), 再看缓存里服务器给过的节点原文。
    /// 都判断不了 (网盘是空的) 时按旧写法发送, 被拒后由调用方换写法重试。返回 (是否新写法, 是否确定)。
    async fn detect_file_schema(&self, account_id: &str) -> (bool, bool) {
        if let Some(acc) = self.account(account_id)
            && let Some(Ok(cap)) = acc.capability::<Map<String, Value>>(capability::FILENODE)
            && cap.contains_key("supportedNodeTypes")
        {
            return (true, true);
        }
        let account = account_id.to_owned();
        if let Ok(raw) = self.read(move |st| st.file_node_raw_sample(&account)).await
            && !raw.is_empty()
            && let Ok(fields) = serde_json::from_str::<Map<String, Value>>(&raw)
        {
            return (fields.contains_key("@type"), true);
        }
        (false, false)
    }
}

/// 写入是否因为属性写法不对被拒 (服务器点名 type、@type 或 mediaType)。
pub(super) fn rejects_file_schema(err: Option<&SetError>) -> bool {
    let Some(err) = err else {
        return false;
    };
    err.is(set_error::INVALID_PROPERTIES)
        && err
            .properties
            .iter()
            .any(|p| p == "type" || p == "@type" || p == "mediaType")
}

/// 按服务器写法复制并改写 FileNode/set 的 create 与 update, 调用方的对象不变 (换写法重试时还能从原样再改一次)。
/// 新写法: 新建对象补 @type (有 blobId 为 File, 否则 Directory), type 改名 mediaType; 更新里 @type 不可变, 只改名。
pub(super) fn adapt_file_node_write(
    typed: bool,
    create: &Creates,
    update: &Updates,
) -> (Creates, Updates) {
    if !typed {
        return (create.clone(), update.clone());
    }
    let c = create
        .iter()
        .map(|(key, v)| {
            let Value::Object(o) = v else {
                return (key.clone(), v.clone());
            };
            let mut o = rename(o);
            if !o.contains_key("@type") {
                let kind = if o.contains_key("blobId") {
                    "File"
                } else {
                    "Directory"
                };
                o.insert("@type".into(), Value::String(kind.into()));
            }
            (key.clone(), Value::Object(o))
        })
        .collect();
    let u = update
        .iter()
        .map(|(id, o)| (id.clone(), rename(o)))
        .collect();
    (c, u)
}

/// type 改名 mediaType。新写法的服务器只收不带参数的 type/subtype: 空串或 "text/plain; charset=utf-8" 整个写入都被拒。
/// 取不出合法值就不发这一项, 由服务器保留原值或自行判断。
fn rename(o: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in o {
        if k != "type" {
            out.insert(k.clone(), v.clone());
            continue;
        }
        let v = match v {
            Value::String(s) => {
                let essence = media_type_essence(s);
                if essence.is_empty() {
                    continue;
                }
                Value::String(essence)
            }
            other => other.clone(),
        };
        out.insert("mediaType".into(), v);
    }
    out
}

/// 去掉参数并转小写, 返回 type/subtype; 不是合法的媒体类型时返回空串。
/// 规则与 Stalwart 的校验一致 (RFC 6838 restricted-name)。
fn media_type_essence(v: &str) -> String {
    let essence = v
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    match essence.split_once('/') {
        Some((top, sub)) if restricted_name(top) && restricted_name(sub) => essence,
        _ => String::new(),
    }
}

fn restricted_name(s: &str) -> bool {
    if s.is_empty() || s.len() > 127 {
        return false;
    }
    s.bytes().enumerate().all(|(i, c)| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || (i > 0 && b"!#$&-^_.+".contains(&c))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(v: Value) -> Map<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => panic!("not an object"),
        }
    }

    #[test]
    fn test_adapt_file_node_write() {
        let create = obj(json!({
            "f": {"parentId": "p", "name": "a.md", "blobId": "b1", "type": "text/markdown"},
            "d": {"parentId": null, "name": "dir"},
        }));
        let update = Updates::from([(
            "x".to_owned(),
            obj(json!({"blobId": "b2", "type": "application/json"})),
        )]);

        // 旧写法原样发送。
        let (c, u) = adapt_file_node_write(false, &create, &update);
        assert_eq!(c["f"]["type"], "text/markdown");
        assert_eq!(u["x"]["type"], "application/json");

        let (c, u) = adapt_file_node_write(true, &create, &update);
        assert_eq!(c["f"]["@type"], "File");
        assert_eq!(c["f"]["mediaType"], "text/markdown");
        assert!(c["f"].get("type").is_none());
        assert_eq!(c["d"]["@type"], "Directory");
        assert!(c["d"].get("mediaType").is_none());
        // @type 不可变: 更新里只改名, 不补。
        assert_eq!(u["x"]["mediaType"], "application/json");
        assert!(!u["x"].contains_key("type") && !u["x"].contains_key("@type"));
        // 调用方的对象不被改动。
        assert!(create["f"].get("@type").is_none());
        assert_eq!(update["x"]["type"], "application/json");
    }

    #[test]
    fn test_rejects_file_schema() {
        let typed: SetError = serde_json::from_value(
            json!({"type": "invalidProperties", "description": "Invalid property.", "properties": ["type"]}),
        )
        .unwrap();
        assert!(rejects_file_schema(Some(&typed)));
        let other: SetError =
            serde_json::from_value(json!({"type": "invalidProperties", "properties": ["name"]}))
                .unwrap();
        assert!(!rejects_file_schema(Some(&other)));
        let forbidden: SetError = serde_json::from_value(json!({"type": "forbidden"})).unwrap();
        assert!(!rejects_file_schema(Some(&forbidden)));
        assert!(!rejects_file_schema(None));
    }

    // 新写法的服务器拒收带参数或为空的媒体类型: 带参数的去掉参数, 取不出合法值的不发。
    #[test]
    fn test_adapt_file_node_write_media_type() {
        let update = Updates::from([
            (
                "a".to_owned(),
                obj(json!({"name": "a.txt", "type": "Text/Plain; charset=utf-8"})),
            ),
            ("b".to_owned(), obj(json!({"name": "b.bin", "type": ""}))),
            (
                "c".to_owned(),
                obj(json!({"name": "c", "type": "not a type"})),
            ),
        ]);
        let (_, u) = adapt_file_node_write(true, &Creates::new(), &update);
        assert_eq!(u["a"]["mediaType"], "text/plain");
        for id in ["b", "c"] {
            assert!(
                !u[id].contains_key("mediaType"),
                "{id}: invalid media type must be omitted"
            );
            assert!(
                !u[id].contains_key("type"),
                "{id}: old property name must not be sent"
            );
        }
    }
}
