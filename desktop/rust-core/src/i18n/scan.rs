//! 扫出后端源码里交给翻译的中文原文, 供测试核对每个语言文件都有译文 (Go `TestBackendTextsTranslated`
//! 用 go/ast 做同样的事)。
//!
//! 认的调用: `t(...)` 取第一个本身就是字符串字面量的参数 (`self.t("原文", ..)`、`catalog.t(语言, "原文", ..)`),
//! `t_context(...)` 取最后一个 (`t_context("folder", "已发送")`)。只做词法分析, 不展开宏;
//! 原文必须直接写成字面量, 拼出来的字符串扫不到。`#[cfg(test)]` 标着的条目 (测试模块) 跳过。

use std::fmt;
use std::path::{Path, PathBuf};

/// 一条交给翻译的原文与它的位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceText {
    pub text: String,
    /// `文件:行`。
    pub location: String,
}

/// 递归扫描目录下全部 `.rs` 文件。
pub fn scan_sources(root: &Path) -> std::io::Result<Vec<SourceText>> {
    let mut files = Vec::new();
    collect_files(root, &mut files)?;
    files.sort();
    let mut out = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file)?;
        let name = file.display().to_string();
        out.extend(scan_text(&text).into_iter().map(|(text, line)| SourceText {
            text,
            location: format!("{name}:{line}"),
        }));
    }
    Ok(out)
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_files(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Ident(String),
    /// 普通字符串或原始字符串字面量 (已解开转义)。
    Str(String),
    Punct(char),
    /// 字节串、字符、数字等用不到内容的字面量。
    Other,
}

impl fmt::Display for Tok {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ident(s) => f.write_str(s),
            Self::Str(s) => write!(f, "{s:?}"),
            Self::Punct(c) => write!(f, "{c}"),
            Self::Other => f.write_str("_"),
        }
    }
}

/// 一段源码里的原文与所在行。
fn scan_text(src: &str) -> Vec<(String, usize)> {
    let toks = strip_test_items(tokenize(src));
    let mut out = Vec::new();
    for (i, (tok, _)) in toks.iter().enumerate() {
        let Tok::Ident(name) = tok else { continue };
        if name != "t" && name != "t_context" {
            continue;
        }
        if !matches!(toks.get(i + 1), Some((Tok::Punct('('), _))) {
            continue;
        }
        if i > 0 && matches!(toks.get(i - 1), Some((Tok::Ident(kw), _)) if kw == "fn") {
            continue;
        }
        let literals = literal_args(&toks[i + 2..]);
        let picked = if name == "t" {
            literals.into_iter().next()
        } else {
            literals.into_iter().last()
        };
        if let Some(found) = picked {
            out.push(found);
        }
    }
    out
}

/// 调用参数里本身就是一个字符串字面量的那些 (只看最外层)。`toks` 从左括号之后开始。
fn literal_args(toks: &[(Tok, usize)]) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut current: Vec<&(Tok, usize)> = Vec::new();
    let mut finish = |arg: &mut Vec<&(Tok, usize)>| {
        if let [(Tok::Str(s), line)] = arg.as_slice() {
            out.push((s.clone(), *line));
        }
        arg.clear();
    };
    for tok in toks {
        match tok.0 {
            Tok::Punct('(' | '[' | '{') => depth += 1,
            Tok::Punct(')' | ']' | '}') if depth == 0 => {
                finish(&mut current);
                break;
            }
            Tok::Punct(')' | ']' | '}') => depth -= 1,
            Tok::Punct(',') if depth == 0 => {
                finish(&mut current);
                continue;
            }
            _ => {}
        }
        current.push(tok);
    }
    out
}

/// 去掉 `#[cfg(test)]` 标着的条目 (到条目末尾的 `;` 或配对的 `}`); `#![cfg(test)]` 去掉整个文件。
fn strip_test_items(toks: Vec<(Tok, usize)>) -> Vec<(Tok, usize)> {
    let mut out = Vec::with_capacity(toks.len());
    let mut i = 0;
    while i < toks.len() {
        if let Some(len) = cfg_test_attr(&toks[i..]) {
            if matches!(toks.get(i + 1), Some((Tok::Punct('!'), _))) {
                return Vec::new();
            }
            i = skip_item(&toks, i + len);
            continue;
        }
        if let Some(tok) = toks.get(i) {
            out.push(tok.clone());
        }
        i += 1;
    }
    out
}

/// `#[cfg(test)]` 或 `#![cfg(test)]` 的长度。
fn cfg_test_attr(toks: &[(Tok, usize)]) -> Option<usize> {
    let text: Vec<String> = toks.iter().take(8).map(|(t, _)| t.to_string()).collect();
    let words: Vec<&str> = text.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["#", "[", "cfg", "(", "test", ")", "]", ..] => Some(7),
        ["#", "!", "[", "cfg", "(", "test", ")", "]", ..] => Some(8),
        _ => None,
    }
}

/// 从 `start` 起跳过一个条目 (连同它前面的其它属性), 返回条目之后的位置。
fn skip_item(toks: &[(Tok, usize)], start: usize) -> usize {
    let mut depth = 0usize;
    let mut i = start;
    while let Some((tok, _)) = toks.get(i) {
        i += 1;
        match tok {
            Tok::Punct('(' | '[' | '{') => depth += 1,
            Tok::Punct(')' | ']') => depth = depth.saturating_sub(1),
            Tok::Punct('}') => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i;
                }
            }
            Tok::Punct(';') if depth == 0 => return i,
            _ => {}
        }
    }
    i
}

/// 词法分析: 跳过注释, 解开字符串字面量的转义, 区分字符字面量与生命周期。
fn tokenize(src: &str) -> Vec<(Tok, usize)> {
    let chars: Vec<char> = src.chars().collect();
    let mut toks = Vec::new();
    let mut line = 1usize;
    let mut i = 0usize;
    let at = |i: usize| chars.get(i).copied();
    while let Some(c) = at(i) {
        if c == '\n' {
            line += 1;
            i += 1;
        } else if c.is_whitespace() {
            i += 1;
        } else if c == '/' && at(i + 1) == Some('/') {
            while at(i).is_some_and(|c| c != '\n') {
                i += 1;
            }
        } else if c == '/' && at(i + 1) == Some('*') {
            let mut depth = 0usize;
            while let Some(c) = at(i) {
                if c == '/' && at(i + 1) == Some('*') {
                    depth += 1;
                    i += 2;
                } else if c == '*' && at(i + 1) == Some('/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    if c == '\n' {
                        line += 1;
                    }
                    i += 1;
                }
            }
        } else if c == '"' {
            let start_line = line;
            let (s, next) = cooked_string(&chars, i + 1, &mut line);
            toks.push((Tok::Str(s), start_line));
            i = next;
        } else if c == '\'' {
            if at(i + 1) == Some('\\') {
                // 转义的字符字面量: 跳过反斜杠与被转义的字符, 再到下一个单引号。
                i += 3;
                while at(i).is_some_and(|c| c != '\'') {
                    i += 1;
                }
                i += 1;
                toks.push((Tok::Other, line));
            } else if at(i + 2) == Some('\'') {
                i += 3;
                toks.push((Tok::Other, line));
            } else {
                // 生命周期或标签。
                i += 1;
            }
        } else if c.is_alphanumeric() || c == '_' {
            let start = i;
            while at(i).is_some_and(|c| c.is_alphanumeric() || c == '_') {
                i += 1;
            }
            let word: String = chars.get(start..i).unwrap_or_default().iter().collect();
            let raw_prefix = matches!(word.as_str(), "r" | "br" | "cr");
            let string_prefix = matches!(word.as_str(), "b" | "c");
            if raw_prefix && matches!(at(i), Some('"' | '#')) {
                let start_line = line;
                let (s, next) = raw_string(&chars, i, &mut line);
                let tok = if word == "r" { Tok::Str(s) } else { Tok::Other };
                toks.push((tok, start_line));
                i = next;
            } else if string_prefix && at(i) == Some('"') {
                let (_, next) = cooked_string(&chars, i + 1, &mut line);
                toks.push((Tok::Other, line));
                i = next;
            } else if word.starts_with(|c: char| c.is_ascii_digit()) {
                toks.push((Tok::Other, line));
            } else {
                toks.push((Tok::Ident(word), line));
            }
        } else {
            toks.push((Tok::Punct(c), line));
            i += 1;
        }
    }
    toks
}

/// 普通字符串: `start` 在左引号之后, 返回内容与右引号之后的位置。
fn cooked_string(chars: &[char], start: usize, line: &mut usize) -> (String, usize) {
    let mut out = String::new();
    let mut i = start;
    while let Some(&c) = chars.get(i) {
        i += 1;
        match c {
            '"' => return (out, i),
            '\n' => {
                *line += 1;
                out.push(c);
            }
            '\\' => {
                let Some(&e) = chars.get(i) else { break };
                i += 1;
                match e {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '0' => out.push('\0'),
                    'x' => {
                        let hex: String = chars.get(i..i + 2).unwrap_or_default().iter().collect();
                        i += 2;
                        if let Some(ch) =
                            u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
                        {
                            out.push(ch);
                        }
                    }
                    'u' => {
                        // \u{XXXX}
                        let mut hex = String::new();
                        while let Some(&h) = chars.get(i) {
                            i += 1;
                            match h {
                                '{' => {}
                                '}' => break,
                                _ => hex.push(h),
                            }
                        }
                        if let Some(ch) =
                            u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
                        {
                            out.push(ch);
                        }
                    }
                    '\n' => {
                        // 行尾的反斜杠: 连同下一行开头的空白一起去掉。
                        *line += 1;
                        while chars.get(i).is_some_and(|c| c.is_whitespace()) {
                            if chars.get(i) == Some(&'\n') {
                                *line += 1;
                            }
                            i += 1;
                        }
                    }
                    other => out.push(other),
                }
            }
            _ => out.push(c),
        }
    }
    (out, i)
}

/// 原始字符串: `start` 在前缀之后 (指向 `#` 或 `"`)。
fn raw_string(chars: &[char], start: usize, line: &mut usize) -> (String, usize) {
    let mut i = start;
    let mut hashes = 0usize;
    while chars.get(i) == Some(&'#') {
        hashes += 1;
        i += 1;
    }
    i += 1; // 左引号
    let mut out = String::new();
    while let Some(&c) = chars.get(i) {
        if c == '"' && (1..=hashes).all(|k| chars.get(i + k) == Some(&'#')) {
            return (out, i + 1 + hashes);
        }
        if c == '\n' {
            *line += 1;
        }
        out.push(c);
        i += 1;
    }
    (out, i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_translation_calls() {
        let src = r##"
// t("注释里的不算")
/* t("块注释 /* 嵌套 */ 也不算") */
fn t(&self, source: &str) -> String { source.into() }
fn notify(a: &App, c: &Catalog, locale: &str) {
    let _ = a.t("新邮件", &[]);
    let _ = c.t(locale, "收到 {0} 封新邮件", &[&3]);
    let _ = a.t_context("folder", "已发送", &[]);
    let _ = catalog().t_context(locale, "folder", "已删除", &[]);
    let _ = a.t(
        "跨行\
         续写",
        &[&"不是原文"],
    );
    let _ = a.t(r#"原始"串"#, &[]);
    let _ = a.t(format!("{}", 1).as_str(), &[]);
    let _: &'static str = "x";
    let _ = ('"', '\'');
    let _ = a.t("转义\"引号\u{4e2d}", &[]);
}
#[cfg(test)]
mod helpers;
fn after() { let _ = a.t("测试辅助声明之后的也算", &[]); }
#[cfg(test)]
mod tests {
    #[test]
    fn x() { let _ = a.t("测试里的不算", &[]); }
}
"##;
        let got: Vec<(String, usize)> = scan_text(src);
        let texts: Vec<&str> = got.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(
            texts,
            [
                "新邮件",
                "收到 {0} 封新邮件",
                "已发送",
                "已删除",
                "跨行续写",
                "原始\"串",
                "转义\"引号中",
                "测试辅助声明之后的也算",
            ]
        );
        assert_eq!(got.first().map(|(_, l)| *l), Some(6));
    }

    #[test]
    fn whole_test_file_skipped() {
        assert!(scan_text("#![cfg(test)]\nfn f() { a.t(\"x\", &[]); }").is_empty());
    }
}
