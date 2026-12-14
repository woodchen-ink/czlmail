//! 「我的签名」(Go `signature_library.go` 的本机部分): 自己的签名库, 写信时按这一封选用
//! (例如对外不带私人电话的版本), 不改发件身份上的签名。
//!
//! 跨设备同步与模板相同, 存成个人网盘的 CZL Mail/signatures.json, 逐条"最后修改者胜", 删除留墓碑。
//! 本机与标签一样每条一行 app_settings (signature:<id>), 值是 {name, html} 的 JSON, 空值是墓碑,
//! 不用为它建表。签名里的图片多是 data: URI, 单个签名限制在 [`MAX_SIGNATURE_BYTES`] 以内, 免得同步文件过大。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    App, LocalMethod, account_looks::truncate_chars, args::reply, hooks::DriveFile,
    message_tags::collapse_spaces, settings::EVENT_SETTINGS_CHANGED, templates::new_id,
};
use crate::{AppError, AppResult, gojson::null_default, gostrings, store::TimedSetting};

/// 本机 app_settings 里签名的键前缀, 后接签名 id。
pub(super) const LIBRARY_SIGNATURE_PREFIX: &str = "signature:";
const MAX_SIGNATURE_BYTES: usize = 256 << 10;
const MAX_SIGNATURE_NAME: usize = 64;

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "ListLibrarySignatures" => |a, _| reply(list_library_signatures(a)?),
        "SaveLibrarySignature" => |a, args| reply(save_library_signature(a, args.get(0)?)?),
        "DeleteLibrarySignature" => |a, args| {
            delete_library_signature(a, &args.get::<String>(0)?)?;
            Ok(Value::Null)
        },
        _ => return None,
    })
}

/// 签名库里的一个签名; HTML 已由界面清洗过 (sanitizeInline)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct LibrarySignature {
    #[serde(default, deserialize_with = "null_default")]
    pub(super) id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub(super) name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub(super) html: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SignatureValue {
    #[serde(default, deserialize_with = "null_default")]
    pub(super) name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub(super) html: String,
}

pub(super) fn normalize_signature_name(name: &str) -> String {
    truncate_chars(&collapse_spaces(name), MAX_SIGNATURE_NAME)
}

pub(super) fn encode_signature_value(v: &SignatureValue) -> String {
    if v.name.is_empty() && v.html.is_empty() {
        return String::new();
    }
    crate::gojson::to_string(v).unwrap_or_default()
}

pub(super) fn decode_signature_value(s: &str) -> SignatureValue {
    let mut v: SignatureValue = if s.is_empty() {
        SignatureValue::default()
    } else {
        serde_json::from_str(s).unwrap_or_default()
    };
    v.name = normalize_signature_name(&v.name);
    v
}

/// 签名库, 按名字排序。
fn list_library_signatures(a: &App) -> AppResult<Vec<LibrarySignature>> {
    let rows = a
        .store()?
        .timed_settings_with_prefix(LIBRARY_SIGNATURE_PREFIX)?;
    Ok(library_signature_list(&rows))
}

fn library_signature_list(rows: &HashMap<String, TimedSetting>) -> Vec<LibrarySignature> {
    let mut out: Vec<LibrarySignature> = rows
        .iter()
        .filter_map(|(id, row)| {
            let v = decode_signature_value(&row.value);
            (!v.name.is_empty() || !v.html.is_empty()).then(|| LibrarySignature {
                id: id.clone(),
                name: v.name,
                html: v.html,
            })
        })
        .collect();
    out.sort_by(|x, y| {
        gostrings::to_lower(&x.name)
            .cmp(&gostrings::to_lower(&y.name))
            .then_with(|| x.id.cmp(&y.id))
    });
    out
}

/// 新建 (id 为空) 或修改签名库里的一个签名, 返回保存后的签名。
fn save_library_signature(a: &App, sig: LibrarySignature) -> AppResult<LibrarySignature> {
    a.store()?;
    let v = SignatureValue {
        name: normalize_signature_name(&sig.name),
        html: sig.html.trim().to_owned(),
    };
    if v.name.is_empty() {
        return Err(AppError::new(2178, "signature name is empty"));
    }
    if v.html.len() > MAX_SIGNATURE_BYTES {
        return Err(AppError::new(
            2177,
            format!("signature is larger than {} KB", MAX_SIGNATURE_BYTES >> 10),
        ));
    }
    let mut id = sig.id.trim().to_owned();
    if id.is_empty() {
        id = new_id()?;
    }
    put_library_signature(a, &id, &encode_signature_value(&v))?;
    Ok(LibrarySignature {
        id,
        name: v.name,
        html: v.html,
    })
}

/// 删除签名库里的一个签名 (留墓碑, 别的设备同步时也删掉)。
fn delete_library_signature(a: &App, id: &str) -> AppResult<()> {
    a.store()?;
    put_library_signature(a, id.trim(), "")
}

fn put_library_signature(a: &App, id: &str, value: &str) -> AppResult<()> {
    if id.is_empty() {
        return Err(AppError::new(2178, "signature id is empty"));
    }
    if a.put_synced_setting(&format!("{LIBRARY_SIGNATURE_PREFIX}{id}"), value)? {
        a.emit(EVENT_SETTINGS_CHANGED, Vec::new());
        a.hooks.drive_file_changed(DriveFile::Signatures);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::TestApp;

    fn sig(id: &str, name: &str, html: &str) -> LibrarySignature {
        LibrarySignature {
            id: id.to_owned(),
            name: name.to_owned(),
            html: html.to_owned(),
        }
    }

    /// 签名库: 新建拿到 id, 修改按 id, 名字必填, 单个签名有大小上限, 删除留墓碑。
    #[test]
    fn save_library_signature_cases() {
        let t = TestApp::new();
        let ext = save_library_signature(&t.app, sig("", "  External  ", "<p>Martin</p>")).unwrap();
        assert!(!ext.id.is_empty() && ext.name == "External", "{ext:?}");
        save_library_signature(&t.app, sig("", "Internal", "<p>Martin, +420 …</p>")).unwrap();
        save_library_signature(&t.app, sig(&ext.id, "Customers", "<p>M.</p>")).unwrap();
        assert_eq!(
            save_library_signature(&t.app, sig("", " ", "<p>x</p>"))
                .unwrap_err()
                .code,
            2178
        );
        let big = format!("<p>{}</p>", "x".repeat(MAX_SIGNATURE_BYTES));
        assert_eq!(
            save_library_signature(&t.app, sig("", "Big", &big))
                .unwrap_err()
                .code,
            2177
        );

        let list = list_library_signatures(&t.app).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(
            (list[0].name.as_str(), list[0].id.as_str()),
            ("Customers", ext.id.as_str())
        );
        assert_eq!(list[1].name, "Internal");

        // 存的值与 Go 的 json.Marshal 相同 (HTML 字符转义)。
        let raw = t
            .store()
            .string_setting(&format!("{LIBRARY_SIGNATURE_PREFIX}{}", ext.id))
            .unwrap();
        assert_eq!(
            raw,
            r#"{"name":"Customers","html":"\u003cp\u003eM.\u003c/p\u003e"}"#
        );

        delete_library_signature(&t.app, &ext.id).unwrap();
        assert_eq!(list_library_signatures(&t.app).unwrap().len(), 1);
        let rows = t
            .store()
            .timed_settings_with_prefix(LIBRARY_SIGNATURE_PREFIX)
            .unwrap();
        assert_eq!(
            rows[&ext.id].value, "",
            "deleted signature must leave a tombstone"
        );
        assert_eq!(
            delete_library_signature(&t.app, " ").unwrap_err().code,
            2178
        );
    }
}
