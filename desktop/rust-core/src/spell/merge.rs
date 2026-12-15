//! 把各语言的检查结果与建议合并成一份。

use std::collections::{HashMap, HashSet};

use unicode_normalization::UnicodeNormalization;

use super::Misspelling;

/// 只保留每种语言都报的错误: 一个词只有在没有任何语言认可时才算错。
/// `per_lang` 是同一段文字在各语言下的错误。
pub fn merge(per_lang: &[Vec<Misspelling>]) -> Vec<Misspelling> {
    let Some(first) = per_lang.first() else {
        return Vec::new();
    };
    let mut count: HashMap<(u32, u32), usize> = HashMap::new();
    for errs in per_lang {
        let mut seen = HashSet::new();
        for e in errs {
            let k = (e.start, e.length);
            if seen.insert(k) {
                *count.entry(k).or_default() += 1;
            }
        }
    }
    let mut out = Vec::new();
    for e in first {
        if let Some(n) = count.get_mut(&(e.start, e.length))
            && *n == per_lang.len()
        {
            out.push(e.clone());
            *n = 0; // 每个范围只报一次
        }
    }
    out
}

/// 把各语言的建议交错合并, 最好的在前, 不重复 (不分大小写)。
pub fn merge_suggestions(per_lang: &[Vec<String>], limit: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut i = 0;
    while out.len() < limit {
        let mut more = false;
        for list in per_lang {
            let Some(s) = list.get(i) else {
                continue;
            };
            more = true;
            if seen.insert(s.to_lowercase()) {
                out.push(s.clone());
                if out.len() == limit {
                    break;
                }
            }
        }
        if !more {
            break;
        }
        i += 1;
    }
    out
}

/// 给各语言的建议列表排序, 最好的几条离原词最近的语言排在前面, 每种语言内部的顺序不变。
/// 这样英文拼错 ("speling") 时, 排前面的是英文列表 ("spelling"), 而不是只是长得像的捷克语词 ("spalin")。
pub fn by_closeness(word: &str, per_lang: Vec<Vec<String>>) -> Vec<Vec<String>> {
    // 每种语言前三条建议里离原词最近的距离; 没有建议的语言为 None, 排在最后。
    let best: Vec<Option<usize>> = per_lang
        .iter()
        .map(|list| list.iter().take(3).map(|s| distance(word, s)).min())
        .collect();
    let mut order: Vec<usize> = (0..per_lang.len()).collect();
    order.sort_by(|&a, &b| {
        match (
            best.get(a).copied().flatten(),
            best.get(b).copied().flatten(),
        ) {
            (Some(da), Some(db)) => da.cmp(&db),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
    });
    let mut lists: Vec<Option<Vec<String>>> = per_lang.into_iter().map(Some).collect();
    order
        .into_iter()
        .filter_map(|k| lists.get_mut(k).and_then(Option::take))
        .collect()
}

/// 以半步为单位的编辑距离: 只改大小写或变音符号算 1, 其他插入、删除、替换算 2。
/// "kun" 离 "kůň" 比离 "kino" 近。
fn distance(a: &str, b: &str) -> usize {
    let ra: Vec<char> = a.chars().collect();
    let rb: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=rb.len()).map(|j| 2 * j).collect();
    let mut cur = vec![0; rb.len() + 1];
    for (i, &ca) in ra.iter().enumerate() {
        cur[0] = 2 * (i + 1);
        for (j, &cb) in rb.iter().enumerate() {
            let mut sub = prev[j];
            if ca != cb {
                sub += if base(ca) == base(cb) { 1 } else { 2 };
            }
            cur[j + 1] = sub.min(prev[j + 1] + 2).min(cur[j] + 2);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[rb.len()]
}

/// 去掉大小写与变音符号的字母。
fn base(c: char) -> char {
    let lower: String = c.to_lowercase().collect();
    lower.nfd().next().unwrap_or(c)
}

#[cfg(test)]
mod tests {
    use super::super::Action;
    use super::*;

    fn err(start: u32, length: u32) -> Misspelling {
        Misspelling {
            start,
            length,
            action: Action::SUGGEST,
            replacement: String::new(),
        }
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn merge_keeps_words_no_language_accepts() {
        let cs = vec![err(0, 6), err(10, 7)];
        let en = vec![err(10, 7), err(20, 4)];
        assert_eq!(merge(&[cs.clone(), en]), vec![err(10, 7)]);
        assert_eq!(merge(std::slice::from_ref(&cs)), cs);
        assert!(merge(&[]).is_empty());
    }

    #[test]
    fn merge_suggestions_interleaves() {
        let got = merge_suggestions(
            &[strings(&["kůň", "kun", "kuna"]), strings(&["Kun", "kin"])],
            4,
        );
        assert_eq!(got, strings(&["kůň", "Kun", "kin", "kuna"]));
    }

    #[test]
    fn by_closeness_puts_the_nearest_language_first() {
        let cs = strings(&["spalin", "spaliny"]);
        let en = strings(&["spelling", "spieling"]);
        let got = merge_suggestions(&by_closeness("speling", vec![cs, en]), 4);
        assert_eq!(got, strings(&["spelling", "spalin", "spieling", "spaliny"]));

        let got = merge_suggestions(
            &by_closeness(
                "kun",
                vec![strings(&["kino", "kupon"]), strings(&["kůň", "kuna"])],
            ),
            2,
        );
        assert_eq!(got, strings(&["kůň", "kino"]));

        let got = by_closeness("x", vec![Vec::new(), strings(&["y"])]);
        assert_eq!(got[0].len(), 1, "an empty list must go last: {got:?}");
    }
}
