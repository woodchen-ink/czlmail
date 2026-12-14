//! Outlook 和 Apple Mail 把签名 (SignedData) 编成不定长的 BER (30 80 … 00 00), 只认 DER 的解析读不了。
//! [`ber_to_der`] 把不定长改成定长, 把分段的 OCTET STRING 合成一段。
//! 本来就是 DER 的部分 (证书、签名属性) 逐字节原样保留, 它们的签名与摘要不受影响。
//!
//! 另有读写 DER 元素的小工具 ([`read_tlv`] / [`children`] / [`encode`]), 签名与核对共用。

const MAX_BER_DEPTH: usize = 64;

/// BER 转 DER; 格式不对时返回 `None`。
pub(super) fn ber_to_der(b: &[u8]) -> Option<Vec<u8>> {
    let (out, rest, _) = element(b, 0)?;
    // 签名后面只允许补零。
    if rest.iter().any(|&c| c != 0) {
        return None;
    }
    Some(out)
}

/// 转换 `b` 开头的一个元素。返回的布尔值表示输出与输入不同。
fn element(b: &[u8], depth: usize) -> Option<(Vec<u8>, &[u8], bool)> {
    if depth > MAX_BER_DEPTH || b.len() < 2 {
        return None;
    }
    let first = *b.first()?;
    let mut i = 1;
    if first & 0x1f == 0x1f {
        // 多字节标签
        loop {
            let c = *b.get(i)?;
            i += 1;
            if c & 0x80 == 0 {
                break;
            }
        }
    }
    let tag = b.get(..i)?;
    let constructed = first & 0x20 != 0;
    let mut len = usize::from(*b.get(i)?);
    i += 1;
    let indefinite = len == 0x80;
    if indefinite && !constructed {
        return None;
    }
    if len > 0x80 {
        let n = len & 0x7f;
        if n > 4 {
            return None;
        }
        len = 0;
        for &c in b.get(i..i + n)? {
            len = len << 8 | usize::from(c);
        }
        i += n;
    }

    let mut body;
    let mut after;
    if indefinite {
        body = b.get(i..)?;
        after = &b[b.len()..];
    } else {
        let end = i.checked_add(len)?;
        body = b.get(i..end)?;
        after = b.get(end..)?;
        if !constructed {
            return Some((b.get(..end)?.to_vec(), after, false));
        }
    }

    let mut kids = Vec::new();
    let mut changed = false;
    loop {
        if indefinite {
            if body.len() < 2 {
                return None;
            }
            if body.starts_with(&[0, 0]) {
                after = body.get(2..)?;
                break;
            }
        } else if body.is_empty() {
            break;
        }
        let (child, rest, child_changed) = element(body, depth + 1)?;
        kids.push(child);
        changed |= child_changed;
        body = rest;
    }

    if first == 0x24 {
        // 分段的 OCTET STRING: DER 里必须是一段 (0x04)
        let mut content = Vec::new();
        for child in &kids {
            if child.first() != Some(&0x04) {
                return None;
            }
            content.extend_from_slice(der_content(child)?);
        }
        return Some((encode(&[0x04], &content), after, true));
    }
    if !indefinite && !changed {
        return Some((b.get(..b.len() - after.len())?.to_vec(), after, false));
    }
    Some((encode(tag, &kids.concat()), after, true))
}

/// 一个 DER 元素 (单字节标签, 定长) 的内容。
fn der_content(b: &[u8]) -> Option<&[u8]> {
    let (tlv, rest) = read_tlv(b)?;
    rest.is_empty().then_some(tlv.content)
}

/// 按 DER 编码一个元素: 标签 + 定长长度 + 内容。
pub(super) fn encode(tag: &[u8], content: &[u8]) -> Vec<u8> {
    let mut out = tag.to_vec();
    let n = content.len();
    if n < 0x80 {
        out.push(n as u8); // n < 0x80
    } else {
        let be = n.to_be_bytes();
        let start = be.iter().position(|&b| b != 0).unwrap_or(be.len() - 1);
        let width = be.len() - start;
        out.push(0x80 | width as u8); // width <= 8
        out.extend_from_slice(be.get(start..).unwrap_or_default());
    }
    out.extend_from_slice(content);
    out
}

/// 一个单字节标签、定长的 DER 元素。
#[derive(Debug, Clone, Copy)]
pub(super) struct Tlv<'a> {
    pub tag: u8,
    /// 整个元素 (标签、长度与内容)。
    pub full: &'a [u8],
    pub content: &'a [u8],
}

/// 读 `b` 开头的一个 DER 元素, 返回它与其后的字节。
pub(super) fn read_tlv(b: &[u8]) -> Option<(Tlv<'_>, &[u8])> {
    let (&tag, rest) = b.split_first()?;
    if tag & 0x1f == 0x1f {
        return None;
    }
    let (&first, mut rest) = rest.split_first()?;
    let len = if first < 0x80 {
        usize::from(first)
    } else {
        let n = usize::from(first & 0x7f);
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        let mut len = 0usize;
        for &c in rest.get(..n)? {
            len = len << 8 | usize::from(c);
        }
        rest = rest.get(n..)?;
        len
    };
    let content = rest.get(..len)?;
    let header = b.len() - rest.len();
    let full = b.get(..header + len)?;
    Some((Tlv { tag, full, content }, rest.get(len..)?))
}

/// 拆开一个复合元素的内容。
pub(super) fn children(mut content: &[u8]) -> Option<Vec<Tlv<'_>>> {
    let mut out = Vec::new();
    while !content.is_empty() {
        let (tlv, rest) = read_tlv(content)?;
        out.push(tlv);
        content = rest;
    }
    Some(out)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// 把前 `levels` 层的复合元素改写成不定长 BER, 模仿 Outlook / Apple Mail 的写法。
    /// OCTET STRING 拆成两段 (0x24), 检验分段合并。
    pub(in crate::smime) fn to_indefinite(mut der: &[u8], levels: usize) -> Vec<u8> {
        let mut out = Vec::new();
        while !der.is_empty() {
            let (tlv, rest) = read_tlv(der).expect("test DER");
            match tlv.tag {
                tag if tag & 0x20 != 0 && levels > 0 => {
                    out.extend_from_slice(&[tag, 0x80]);
                    out.extend(to_indefinite(tlv.content, levels - 1));
                    out.extend_from_slice(&[0, 0]);
                }
                0x04 if tlv.content.len() > 1 && levels > 0 => {
                    let half = tlv.content.len() / 2;
                    out.extend_from_slice(&[0x24, 0x80]);
                    out.extend(encode(&[0x04], &tlv.content[..half]));
                    out.extend(encode(&[0x04], &tlv.content[half..]));
                    out.extend_from_slice(&[0, 0]);
                }
                _ => out.extend_from_slice(tlv.full),
            }
            der = rest;
        }
        out
    }

    #[test]
    fn ber_to_der_rejects_malformed() {
        for bad in [
            &[0x30, 0x80, 0x02, 0x01, 0x01][..],
            &[0x04, 0x80, 0, 0],
            &[0x30, 0x05, 0x02],
        ] {
            assert!(ber_to_der(bad).is_none(), "{bad:02x?}: want error");
        }
    }

    #[test]
    fn ber_to_der_keeps_der_and_merges_segments() {
        let der = [0x30, 0x08, 0x02, 0x01, 0x01, 0x04, 0x03, 1, 2, 3];
        assert_eq!(ber_to_der(&der).as_deref(), Some(&der[..]));
        for levels in 0..=4 {
            assert_eq!(
                ber_to_der(&to_indefinite(&der, levels)).as_deref(),
                Some(&der[..]),
                "levels {levels}"
            );
        }
        // 后面补零可以接受。
        let mut padded = der.to_vec();
        padded.extend_from_slice(&[0, 0]);
        assert_eq!(ber_to_der(&padded).as_deref(), Some(&der[..]));
    }

    #[test]
    fn encode_long_lengths() {
        assert_eq!(encode(&[0x04], &[7; 3]), [0x04, 3, 7, 7, 7]);
        let long = encode(&[0x04], &[0; 0x80]);
        assert_eq!(&long[..3], &[0x04, 0x81, 0x80]);
        let longer = encode(&[0x04], &[0; 0x1234]);
        assert_eq!(&longer[..4], &[0x04, 0x82, 0x12, 0x34]);
    }
}
