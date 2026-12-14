//! Match the known Go cache encodings without changing stored values.
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{MapAccess, Visitor},
};
use serde_json::{Value, json, value::RawValue};
use std::{borrow::Cow, collections::HashMap, fmt};

#[derive(Default)]
struct OrderedObject(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for OrderedObject {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = OrderedObject;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON capability object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut fields = vec![];
                while let Some(entry) = map.next_entry()? {
                    fields.push(entry);
                }
                Ok(OrderedObject(fields))
            }
        }
        deserializer.deserialize_map(Object)
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportProgress {
    done: i64,
    total: i64,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Upstream {
    kind: String,
    status: String,
    status_since: String,
    code: i64,
    reauth_url: String,
    initial_sync: Option<ImportProgress>,
}

// encoding/json matches Go struct names with Unicode simple folding. For
// these ASCII property names, the only non-ASCII equivalents are K/K and S/ſ.
fn field_matches(key: &str, ascii: &str) -> bool {
    key.chars()
        .map(|ch| match ch {
            'K' => 'k',
            'ſ' => 's',
            _ => ch.to_ascii_lowercase(),
        })
        .eq(ascii.chars())
}

// Go replaces unpaired UTF-16 JSON escapes with U+FFFD. Normalize only
// those escapes; ordinary byte sequences and valid surrogate pairs stay put.
fn go_json(raw: &str) -> Cow<'_, str> {
    fn escaped_unit(bytes: &[u8], i: usize) -> Option<u16> {
        let escape = bytes.get(i..)?.strip_prefix(b"\\u")?.get(..4)?;
        let digits = std::str::from_utf8(escape).ok()?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u16::from_str_radix(digits, 16).ok()
    }
    let bytes = raw.as_bytes();
    let mut output = String::new();
    let mut from = 0;
    let mut i = 0;
    let mut quoted = false;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => quoted = !quoted,
            b'\\' if quoted => {
                if let Some(unit) = escaped_unit(bytes, i) {
                    let high = (0xD800..=0xDBFF).contains(&unit);
                    if high
                        && escaped_unit(bytes, i + 6)
                            .is_some_and(|n| (0xDC00..=0xDFFF).contains(&n))
                    {
                        i += 12;
                        continue;
                    }
                    if (0xD800..=0xDFFF).contains(&unit) {
                        output.push_str(&raw[from..i]);
                        output.push_str("\\ufffd");
                        from = i + 6;
                    }
                    i += 6;
                    continue;
                }
                i += 2;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    if from == 0 {
        Cow::Borrowed(raw)
    } else {
        output.push_str(&raw[from..]);
        Cow::Owned(output)
    }
}

fn patch_string(target: &mut String, value: &RawValue) -> Result<(), ()> {
    if value.get() != "null" {
        *target = serde_json::from_str(value.get()).map_err(|_| ())?;
    }
    Ok(())
}

fn patch_int(target: &mut i64, value: &RawValue) -> Result<(), ()> {
    if value.get() != "null" {
        *target = value.get().parse().map_err(|_| ())?;
    }
    Ok(())
}

fn object(raw: &RawValue) -> Result<OrderedObject, ()> {
    if raw.get() == "null" {
        Ok(OrderedObject::default())
    } else {
        serde_json::from_str(raw.get()).map_err(|_| ())
    }
}

fn patch_progress(target: &mut Option<ImportProgress>, value: &RawValue) -> Result<(), ()> {
    if value.get() == "null" {
        *target = None;
        return Ok(());
    }
    let current = target.get_or_insert_with(ImportProgress::default);
    for (key, value) in object(value)?.0 {
        if field_matches(&key, "done") {
            patch_int(&mut current.done, &value)?;
        } else if field_matches(&key, "total") {
            patch_int(&mut current.total, &value)?;
        }
    }
    Ok(())
}

fn upstream(raw: &RawValue) -> Result<Upstream, ()> {
    let mut data = Upstream::default();
    for (key, value) in object(raw)?.0 {
        if field_matches(&key, "kind") {
            patch_string(&mut data.kind, &value)?;
        } else if field_matches(&key, "status") {
            patch_string(&mut data.status, &value)?;
        } else if field_matches(&key, "statussince") {
            patch_string(&mut data.status_since, &value)?;
        } else if field_matches(&key, "code") {
            patch_int(&mut data.code, &value)?;
        } else if field_matches(&key, "reauthurl") {
            patch_string(&mut data.reauth_url, &value)?;
        } else if field_matches(&key, "initialsync") {
            patch_progress(&mut data.initial_sync, &value)?;
        }
    }
    Ok(data)
}

fn delayed(raw: &RawValue) -> Result<i64, ()> {
    let mut seconds = 0;
    for (key, value) in object(raw)?.0 {
        if field_matches(&key, "maxdelayedsend") {
            patch_int(&mut seconds, &value)?;
        }
    }
    Ok(seconds.max(0))
}

// Go's JSON unmarshaller retains a null element in a []string as an empty
// string. For capability lists that still means "known", not "unknown".
pub(super) fn string_array(raw: &str) -> Vec<String> {
    serde_json::from_str::<Option<Vec<Option<String>>>>(&go_json(raw))
        .ok()
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .map(Option::unwrap_or_default)
        .collect()
}

// decodeAccountOrder ignores Go's Unmarshal type errors, retaining the
// positions of valid entries around an incompatible element as well as null.
pub(super) fn order_array(raw: &str) -> Vec<String> {
    serde_json::from_str::<Option<Vec<Box<RawValue>>>>(&go_json(raw))
        .ok()
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .map(|elem| serde_json::from_str(elem.get()).unwrap_or_default())
        .collect()
}

pub(super) fn capabilities(raw: &str) -> (Value, Option<Upstream>) {
    // Go's map[string]RawMessage assigns the last duplicate capability URI
    // (case sensitive). Only the fields *inside* its value fold case.
    let map: HashMap<_, _> = serde_json::from_str::<OrderedObject>(&go_json(raw))
        .ok()
        .map(|map| map.0.into_iter().collect())
        .unwrap_or_default();
    let legacy = if map.is_empty() {
        string_array(raw)
    } else {
        vec![]
    };
    let has = |key: &str| {
        let uri = format!("urn:ietf:params:jmap:{key}");
        (map.is_empty() && legacy.is_empty()) || map.contains_key(&uri) || legacy.contains(&uri)
    };
    let delay = map
        .get("urn:ietf:params:jmap:submission")
        .and_then(|raw| delayed(raw).ok())
        .unwrap_or_default();
    let upstream = map
        .get("https://czl.net/jmap/upstream")
        .map(|raw| upstream(raw).unwrap_or_default());
    let calendars = has("calendars");
    let contacts = has("contacts");
    (
        json!({
            "submission": has("submission"), "maxDelayedSend": delay,
            "calendars": calendars, "contacts": contacts, "files": has("filenode"),
            "sieve": has("sieve"), "vacation": has("vacationresponse"),
            "directory": has("principals"),
            "calendarParse": calendars && has("calendars:parse"),
            "contactParse": contacts && has("contacts:parse"),
        }),
        upstream,
    )
}
