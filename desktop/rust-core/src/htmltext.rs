//! 把邮件的 HTML 正文转成可读文本。
//!
//! 用途有三处, 要求都是"能读、能搜", 不是还原排版:
//!   - 邮件只有 text/html 部件时, 落库的 body_text 由它生成 (FTS 索引这一列,
//!     索引 HTML 源码等于把标签和内联样式一起搜进去)
//!   - 喂给模型的正文
//!   - MCP 返回的正文
//!
//! 刻意不引 HTML 解析器: 这里不需要构树, 逐段正则替换足够。输出与 Go 版逐字符一致,
//! 正则按 Go RE2 的语义写: `\b` 是 ASCII 词边界 (`(?-u:\b)`), `\s` 只含 ASCII 空白。

mod unescape;

use std::sync::LazyLock;

use regex::Regex;

struct Rules {
    hidden: Regex,
    comment: Regex,
    block_break: Regex,
    tag: Regex,
    blank: Regex,
    spaces: Regex,
    trail_ws: Regex,
}

static RULES: LazyLock<Option<Rules>> = LazyLock::new(|| {
    let re = |pattern: &str| match Regex::new(pattern) {
        Ok(re) => Some(re),
        Err(err) => {
            tracing::error!(%err, pattern, "htmltext: invalid regex");
            None
        }
    };
    Some(Rules {
        // 不可见部件整块丢掉, 否则 CSS 与脚本会被当成正文。
        // 开闭标签各写一遍 (RE2 没有反向引用); 交叉配对在这里无害。
        hidden: re(
            r"(?is)<(script|style|head|title)(?-u:\b)[^>]*>.*?</(script|style|head|title)[\t\n\f\r ]*>",
        )?,
        // 注释里常藏着营销邮件的条件注释。
        comment: re(r"(?s)<!--.*?-->")?,
        // 块级元素的收尾换行, 否则整封信会连成一行。
        block_break: re(
            r"(?i)<(br|/p|/div|/tr|/h[1-6]|/li|/blockquote|/table|/ul|/ol)(?-u:\b)[^>]*>",
        )?,
        tag: re(r"(?s)<[^>]*>")?,
        blank: re(r"\n{3,}")?,
        // 行尾空白与行内的连续空白: HTML 里的缩进换行不是内容。
        spaces: re(r"[ \t\x{00a0}]{2,}")?,
        trail_ws: re(r"[ \t]+\n")?,
    })
});

/// 把 HTML 正文转成纯文本。输入不是 HTML 时原样返回 (去掉首尾空白)。
pub fn convert(s: &str) -> String {
    let Some(r) = RULES.as_ref() else {
        // 正则是常量, 编不过只会出现在开发期; 退回去掉首尾空白的原文, 不让落库失败。
        return s.trim().to_owned();
    };
    let s = r.hidden.replace_all(s, "");
    let s = r.comment.replace_all(&s, "");
    let s = r.block_break.replace_all(&s, "\n");
    let s = r.tag.replace_all(&s, "");

    // 实体在去标签之后再解, 免得 "&lt;script&gt;" 解出来又被当成标签。
    // 按 Go html.UnescapeString 的规则解: 邮件里 &#8203;、&hellip; 这类实体很常见。
    let s = unescape::unescape_string(&s);

    let s = s.replace("\r\n", "\n").replace('\r', "\n");
    let s = r.spaces.replace_all(&s, " ");
    let s = r.trail_ws.replace_all(&s, "\n");
    r.blank.replace_all(&s, "\n\n").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_convert() {
        let cases = [
            (
                "块级元素换行",
                "<p>第一段</p><p>第二段</p>",
                "第一段\n第二段",
            ),
            ("br", "a<br>b<br />c", "a\nb\nc"),
            (
                "丢掉样式与脚本",
                "<style>.a{color:red}</style><script>x=1</script><p>正文</p>",
                "正文",
            ),
            (
                "丢掉注释",
                "<!--[if mso]>outlook<![endif]--><p>正文</p>",
                "正文",
            ),
            (
                "解实体",
                "<p>a &amp; b &lt;c&gt; &nbsp;d &hellip;</p>",
                "a & b <c> d …",
            ),
            (
                "实体里的标签不再当标签",
                "&lt;script&gt;alert(1)&lt;/script&gt;",
                "<script>alert(1)</script>",
            ),
            ("列表", "<ul><li>一</li><li>二</li></ul>", "一\n二"),
            ("压掉空行", "<p>a</p><br><br><br><br><p>b</p>", "a\n\nb"),
            (
                "表格",
                "<table><tr><td>甲</td><td>乙</td></tr><tr><td>丙</td></tr></table>",
                "甲乙\n丙",
            ),
            ("纯文本原样", "没有标签的文本", "没有标签的文本"),
            ("空", "", ""),
        ];
        for (name, input, want) in cases {
            assert_eq!(convert(input), want, "{name}: convert({input:?})");
        }
    }

    // Go 的 `\b` 是 ASCII 词边界: 标签名后紧跟非 ASCII 字母时仍算边界。
    #[test]
    fn ascii_word_boundary_like_go() {
        assert_eq!(convert("<brä>x"), "x");
        assert_eq!(convert("a<brx>b"), "ab");
        assert_eq!(convert("<style\u{3000}>css</style>正文"), "正文");
    }
}
