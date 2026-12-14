//! 从邮件主题与正文里认出一次性验证码 (登录、注册、重置密码等)。
//!
//! 只在附近出现验证码类关键词时才认, 宁可漏认也不误认: 列表里把订单号、金额、年份
//! 当成验证码显示出来, 比不显示更糟。
//!
//! 与 Go 版逐字节对齐: 关键词在小写副本里找, 找到的字节位置直接用在原文上 (Go 同样如此),
//! 所以小写转换按 Go `strings.ToLower` 的单字符映射做, 不用 Rust 的完整映射。

use std::sync::LazyLock;

use regex::Regex;

/// 正文里最多看的字节数。验证码都在邮件开头几段, 往后读只会多出误认。
const SCAN_LIMIT: usize = 2000;

/// 关键词后面最多看的字节数, 关键词前面看得少一些 ("664039 is your code")。
const WINDOW_AFTER: usize = 120;
const WINDOW_BEFORE: usize = 40;

/// 主题带关键词时正文里找验证码的范围, 只看开头。
const FIRST_LIMIT: usize = 500;

/// 按小写匹配。覆盖界面支持的语言与常见服务的写法;
/// "code" 这类短词只在与其它词组合时才可靠, 单独的 "code" 放在最后兜底。
const KEYWORDS: &[&str] = &[
    "验证码",
    "驗證碼",
    "校验码",
    "校驗碼",
    "动态码",
    "動態碼",
    "确认码",
    "確認碼",
    "安全码",
    "登录码",
    "激活码",
    "授权码",
    "口令",
    "verification code",
    "verify code",
    "security code",
    "confirmation code",
    "login code",
    "sign-in code",
    "signin code",
    "one-time",
    "one time",
    "passcode",
    "otp",
    "2fa",
    "two-factor",
    "authentication code",
    "access code",
    "reset code",
    "pin",
    "ověřovací kód",
    "bezpečnostní kód",
    "potvrzovací kód",
    "jednorázový kód",
    "kód",
    "код подтверждения",
    "код проверки",
    "проверочный код",
    "одноразовый код",
    "код",
    "認証コード",
    "確認コード",
    "인증번호",
    "인증 코드",
    "code de vérification",
    "bestätigungscode",
    "código de verificación",
    "codice di verifica",
    "code",
];

/// 单独出现时不足以说明这是验证码邮件的关键词。
const GENERIC: &[&str] = &["code", "pin", "kód", "код", "口令"];

struct Patterns {
    /// 4~8 位数字 (允许中间一个空格或横线分组, 如 "123 456"),
    /// 或 6~8 位同时含大写字母与数字的串 (如 "K7Q2XM")。前后不能紧挨字母数字。
    /// Go 的 `\d` 只含 ASCII 数字, 这里写成 `[0-9]`。
    candidate: Regex,
    /// Go `unicode.IsLetter`: 一般类别 L (Rust 的 `char::is_alphabetic` 范围更大)。
    letter: Regex,
    /// Go `unicode.Latin` / `unicode.Cyrillic` 是 Script 属性, 不是 Script_Extensions。
    latin_or_cyrillic: Regex,
}

static PATTERNS: LazyLock<Option<Patterns>> = LazyLock::new(|| {
    let re = |pattern: &str| match Regex::new(pattern) {
        Ok(re) => Some(re),
        Err(err) => {
            tracing::error!(%err, pattern, "otp: invalid regex");
            None
        }
    };
    Some(Patterns {
        candidate: re(
            r"(?:^|[^\p{L}\p{N}])([0-9]{3,4}[ -][0-9]{3,4}|[0-9]{4,8}|[A-Z0-9]{6,8})(?:$|[^\p{L}\p{N}])",
        )?,
        letter: re(r"^\p{L}$")?,
        latin_or_cyrillic: re(r"^[\p{sc=Latin}\p{sc=Cyrillic}]$")?,
    })
});

/// 返回邮件里的验证码, 认不出时为空。主题优先: 很多服务把验证码直接写在主题里。
pub fn extract(subject: &str, text: &str) -> String {
    let Some(p) = PATTERNS.as_ref() else {
        return String::new();
    };
    let c = find(p, subject);
    if !c.is_empty() {
        return c;
    }
    let text = prefix(text, SCAN_LIMIT);
    let c = find(p, text);
    if !c.is_empty() {
        return c;
    }
    // 主题已经说明是验证码邮件 ("Your one-time code"), 正文里只写 "Enter K7Q2XM to continue"
    // 不再重复关键词: 这时取正文开头第一个像验证码的串。泛化词 (code / pin) 不算说明。
    if strong_keyword(p, subject) {
        return first(p, prefix(text, FIRST_LIMIT));
    }
    String::new()
}

/// 前 `limit` 个字节, 切在字符中间时退到字符边界 (Go 直接按字节切, 残缺字符当 U+FFFD,
/// 对候选的边界判断没有影响)。
fn prefix(s: &str, limit: usize) -> &str {
    if s.len() <= limit {
        return s;
    }
    let mut end = limit;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn strong_keyword(p: &Patterns, s: &str) -> bool {
    let lower = crate::gostrings::to_lower(s);
    KEYWORDS
        .iter()
        .filter(|kw| !GENERIC.contains(kw))
        .any(|kw| {
            lower
                .find(kw)
                .is_some_and(|i| is_word(p, &lower, i, kw.len()))
        })
}

fn first(p: &Patterns, s: &str) -> String {
    for caps in p.candidate.captures_iter(s) {
        let Some(m) = caps.get(1) else { continue };
        if plausible(s, m.start(), m.end(), m.as_str()) {
            return strip_separators(m.as_str());
        }
    }
    String::new()
}

fn find(p: &Patterns, s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let lower = crate::gostrings::to_lower(s);
    let mut best = String::new();
    let mut best_dist: Option<usize> = None;
    for kw in KEYWORDS {
        let mut from = 0;
        while let Some(i) = lower.get(from..).and_then(|rest| rest.find(kw)) {
            let i = i + from;
            from = i + kw.len();
            if !is_word(p, &lower, i, kw.len()) {
                continue;
            }
            if let Some((c, dist)) = nearest(p, s, i, i + kw.len())
                && best_dist.is_none_or(|b| dist < b)
            {
                best = c;
                best_dist = Some(dist);
            }
        }
        // 越靠前的关键词越具体, 认到了就不再看后面的泛化词。
        if !best.is_empty() {
            return best;
        }
    }
    String::new()
}

/// 要求拉丁字母关键词两侧不是字母, 免得 "pin" 命中 "shipping"、"code" 命中 "barcode"。
/// 中日韩关键词不分词, 直接认。
fn is_word(p: &Patterns, s: &str, at: usize, n: usize) -> bool {
    let Some(first) = s.get(at..at + n).and_then(|kw| kw.chars().next()) else {
        return false;
    };
    if u32::from(first) > 0xFF && !matches_char(&p.latin_or_cyrillic, first) {
        return true;
    }
    let before = s
        .get(..at)
        .and_then(|b| b.chars().next_back())
        .unwrap_or(' ');
    let after = s
        .get(at + n..)
        .and_then(|a| a.chars().next())
        .unwrap_or(' ');
    !matches_char(&p.letter, before) && !matches_char(&p.letter, after)
}

fn matches_char(re: &Regex, c: char) -> bool {
    re.is_match(c.encode_utf8(&mut [0; 4]))
}

/// 在关键词 [start, end) 前后的窗口里找离它最近的候选, 返回候选与距离。
fn nearest(p: &Patterns, s: &str, start: usize, end: usize) -> Option<(String, usize)> {
    let mut lo = start.saturating_sub(WINDOW_BEFORE).min(s.len());
    let mut hi = (end + WINDOW_AFTER).min(s.len());
    // 窗口边界可能切在多字节字符中间, 退到字符边界。
    while lo > 0 && !s.is_char_boundary(lo) {
        lo -= 1;
    }
    while hi < s.len() && !s.is_char_boundary(hi) {
        hi += 1;
    }
    let seg = s.get(lo..hi.max(lo))?;
    let mut best: Option<(String, usize)> = None;
    for caps in p.candidate.captures_iter(seg) {
        let Some(m) = caps.get(1) else { continue };
        if !plausible(seg, m.start(), m.end(), m.as_str()) {
            continue;
        }
        let pos = lo + m.start();
        let dist = if pos < start {
            // 关键词前面的候选打折, 正常写法是 "验证码: 123456"。
            start.saturating_sub(lo + m.end()) * 2
        } else {
            pos.saturating_sub(end)
        };
        if best.as_ref().is_none_or(|(_, b)| dist < *b) {
            best = Some((strip_separators(m.as_str()), dist));
        }
    }
    best
}

fn strip_separators(raw: &str) -> String {
    raw.chars().filter(|c| *c != ' ' && *c != '-').collect()
}

/// 排除常见的误认: 年份、金额、时间与日期的一部分、全字母或全数字的大写串里的单词。
fn plausible(seg: &str, from: usize, to: usize, raw: &str) -> bool {
    let digits = raw.chars().filter(char::is_ascii_digit).count();
    let letters = raw.chars().filter(char::is_ascii_uppercase).count();
    // 字母数字混合串必须同时有字母和数字, 否则 "ACCOUNT" "PASSWORD" 这类大写单词也会被认出来。
    if letters > 0 && digits < 2 {
        return false;
    }
    if letters == 0 && digits == 4 && ("1900"..="2099").contains(&raw) {
        return false;
    }
    let mut before = seg.get(..from).unwrap_or("").chars().rev();
    let mut after = seg.get(to..).unwrap_or("").chars();
    let prev = before.next().unwrap_or(' ');
    let prev2 = before.next().unwrap_or(' ');
    let next = after.next().unwrap_or(' ');
    let next2 = after.next().unwrap_or(' ');
    // 金额、编号、百分比: ¥123456 / #123456 / 50%。
    if "$¥€£₽#".contains(prev) || next == '%' {
        return false;
    }
    // 小数、时间、日期、电话号码的一段: 1,234.56 / 12:30 / 2026/11/26 / 400-820-1234。
    // 只有分隔符另一侧还是数字才算; "验证码是 123456。" 句末的标点不影响。
    const SEPS: &str = ".,:/-";
    if SEPS.contains(prev) && prev2.is_ascii_digit() {
        return false;
    }
    if SEPS.contains(next) && next2.is_ascii_digit() {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract() {
        let cases = [
            (
                "subject before keyword",
                "664039 is your password reset code",
                "",
                "664039",
            ),
            (
                "discourse body",
                "Password reset",
                "Use this code to reset your password on Discourse Meta:\n\n664039\n\nThis code expires in 10 minutes.",
                "664039",
            ),
            (
                "chinese",
                "登录验证",
                "您的验证码是 482913，5 分钟内有效。",
                "482913",
            ),
            ("chinese colon", "【某某】验证码：7731", "", "7731"),
            (
                "grouped digits",
                "Sign in",
                "Your verification code is 123 456.",
                "123456",
            ),
            (
                "alphanumeric",
                "Your one-time code",
                "Enter K7Q2XM to continue.",
                "K7Q2XM",
            ),
            ("russian", "Код подтверждения: 5521", "", "5521"),
            (
                "czech",
                "Ověřovací kód",
                "Váš ověřovací kód je 918273.",
                "918273",
            ),
            (
                "sentence end",
                "Security code",
                "Your security code is 445566.",
                "445566",
            ),
            ("no keyword", "Invoice 2611200000509", "Amount 1234.56", ""),
            (
                "promo codes plural",
                "Your Promo Codes for the App Store",
                "Dear CZL LTD, a list of the requested promo codes",
                "",
            ),
            ("year", "Your code", "Valid until 2026.", ""),
            ("amount", "Payment code", "You paid ¥128800 today.", ""),
            (
                "phone",
                "Call us",
                "Verification code hotline 400-820-1234",
                "",
            ),
            ("date", "Verification code", "Sent 2026/11/26", ""),
            ("barcode", "Barcode 12345678", "", ""),
            ("shipping not pin", "Shipping 445566", "", ""),
            ("uppercase word", "VERIFICATION CODE", "PLEASE CONFIRM", ""),
        ];
        for (name, subject, text, want) in cases {
            assert_eq!(
                extract(subject, text),
                want,
                "{name}: extract({subject:?}, {text:?})"
            );
        }
    }

    #[test]
    fn test_extract_needs_strong_subject() {
        // 泛化词 "code" 出现在主题里不足以把正文第一个数字当验证码。
        assert_eq!(
            extract("Code review notes", "Ticket 552211 needs a look."),
            ""
        );
    }

    // 期望值由 Go 版 Extract 对同样的输入生成。
    #[test]
    fn extract_edge_cases_like_go() {
        let cases = [
            ("İİİİ verification code 123456", "", "123456"),
            ("Your PIN", "Use 4821 to unlock, order #998877", ""),
            ("Sign-in code", "Code: AB12CD34 expires 12:30", "AB12CD34"),
            ("验证码", "订单 ¥123456，验证码 778899", "778899"),
            ("Hi", "Ваш код: 7788 действует 5 минут", "7788"),
            ("Login", "one-time passcode 2026 then 554433", "554433"),
            (
                "Your one-time code",
                "Hello, 12/11 meeting. Code XYZ9Q8 now",
                "XYZ9Q8",
            ),
            ("2FA", "100% sure: 445 566-77", ""),
            ("Kód", "kód 123456", "123456"),
            ("x", "shipping pin 9988", "9988"),
        ];
        for (subject, text, want) in cases {
            assert_eq!(
                extract(subject, text),
                want,
                "extract({subject:?}, {text:?})"
            );
        }
    }
}
