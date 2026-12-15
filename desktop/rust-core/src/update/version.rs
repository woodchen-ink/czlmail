//! 版本比较。版本号是 `v年.月.序号` (v1.0.2 之后), 之前是 1.x 的语义化版本: 两种都按三段数字比较,
//! 2026 > 1, 已装 1.x 的用户也能更新上来。

/// `latest` 是否比 `current` 新。current 为 dev 等非版本号时不提示更新。
pub fn newer(latest: &str, current: &str) -> bool {
    let (Some(l), Some(c)) = (parse(latest), parse(current)) else {
        return false;
    };
    l > c
}

/// `v1.2.3` / `1.2.3` / `v1.2.3-rc1` / `v1.2.3+build` → [1, 2, 3]。
fn parse(v: &str) -> Option<[i64; 3]> {
    let v = v.trim();
    let v = v.strip_prefix('v').unwrap_or(v);
    let v = v.find(['-', '+']).map_or(v, |i| &v[..i]);
    let mut out = [0i64; 3];
    let mut parts = v.split('.');
    for slot in &mut out {
        let n: i64 = parts.next()?.parse().ok()?;
        if n < 0 {
            return None;
        }
        *slot = n;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::newer;

    #[test]
    fn test_newer() {
        let cases = [
            ("v0.0.3", "v0.0.2", true),
            ("v0.1.0", "v0.0.9", true),
            ("v1.0.0", "v0.99.99", true),
            ("v0.0.2", "v0.0.2", false),
            ("v0.0.1", "v0.0.2", false),
            ("v0.0.3", "dev", false),
            ("v0.0.3", "v0.0.3-rc1", false),
            ("0.0.4", "v0.0.3", true),
            ("garbage", "v0.0.3", false),
            // v1.0.2 之后改用日期版本号, 已装 1.x 的用户必须能更新上来。
            ("v2026.11.0", "v1.0.2", true),
            ("v2026.12.0", "v2026.11.3", true),
            ("v2026.11.1", "v2026.11.0", true),
        ];
        for (latest, current, want) in cases {
            assert_eq!(
                newer(latest, current),
                want,
                "Newer({latest:?}, {current:?})"
            );
        }
    }
}
