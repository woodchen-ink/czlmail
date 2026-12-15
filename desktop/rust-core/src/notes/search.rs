//! 搜索摘要、目录路径与自动命名。

use super::{Entry, Inner, text::extension};

const SNIPPET_RADIUS: usize = 40;

/// 第一个匹配前后的一行文字; `query` 已经转成小写。
pub(super) fn match_snippet(content: &str, query: &str) -> String {
    let lower = super::text::lower(content);
    let Some(at) = lower.find(query) else {
        return String::new();
    };
    // 小写化可能改变某些文字的字节长度; 只有偏移仍对得上时才截取。
    let end_of_match = at + query.len();
    if lower.len() != content.len()
        || !content.is_char_boundary(at)
        || !content.is_char_boundary(end_of_match)
    {
        return String::new();
    }
    let start = content[..at]
        .char_indices()
        .rev()
        .take(SNIPPET_RADIUS)
        .last()
        .map_or(at, |(i, _)| i);
    let end = content[end_of_match..]
        .char_indices()
        .nth(SNIPPET_RADIUS * 2)
        .map_or(content.len(), |(i, _)| end_of_match + i);
    let mut text = content[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if start > 0 {
        text.insert(0, '…');
    }
    if end < content.len() {
        text.push('…');
    }
    text
}

impl Inner {
    /// 活着的条目的上级目录名, 从根开始用 `/` 连接。
    pub(super) fn folder_path(&self, e: &Entry) -> String {
        let mut parts: Vec<&str> = Vec::new();
        let mut parent = e.parent_id.as_str();
        for _ in 0..=64 {
            if parent.is_empty() {
                break;
            }
            let Some(p) = self.entries.get(parent) else {
                break;
            };
            parts.push(&p.name);
            parent = &p.parent_id;
        }
        parts.reverse();
        parts.join("/")
    }

    /// 在活着的同级里挑 "name"、"name 2"、"name 3"…
    pub(super) fn free_name(
        &self,
        vault: &str,
        parent: &str,
        name: &str,
        directory: bool,
    ) -> String {
        let (stem, ext) = if directory {
            (name, "")
        } else {
            let ext = extension(name);
            (&name[..name.len() - ext.len()], ext)
        };
        let mut candidate = name.to_string();
        let mut n = 2;
        while n < 1000 && self.unique(vault, parent, &candidate, "").is_err() {
            candidate = format!("{stem} {n}{ext}");
            n += 1;
        }
        candidate
    }
}

#[cfg(test)]
mod tests {
    use super::match_snippet;

    #[test]
    fn snippet_cuts_on_characters() {
        assert_eq!(
            match_snippet("开头\n\n这里记录 HMRC 参考税号 1234", "hmrc"),
            "开头 这里记录 HMRC 参考税号 1234"
        );
        let long = format!("{}needle{}", "a".repeat(50), "b".repeat(100));
        let got = match_snippet(&long, "needle");
        assert_eq!(got, format!("…{}needle{}…", "a".repeat(40), "b".repeat(80)));
        assert_eq!(match_snippet("nothing", "x"), "");
    }
}
