//! 年内查表, 移植自 rrule-go v1.8.2 `rrule.go` 的 `init` (MIT, Copyright (c) 2017-2023 Teambition)。
//!
//! 下标是一年中的第几天 (从 0 起)。每张表都比一年多 7 天, 用来处理跨年的周。

use std::sync::LazyLock;

/// 各月第一天在年中的下标, 末项是年长。
pub(super) const M366_RANGE: [i64; 13] =
    [0, 31, 60, 91, 121, 152, 182, 213, 244, 274, 305, 335, 366];
pub(super) const M365_RANGE: [i64; 13] =
    [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334, 365];

pub(super) struct Masks {
    /// 这一天的月份 (1–12)。
    pub(super) m366: Vec<i64>,
    pub(super) m365: Vec<i64>,
    /// 这一天是当月第几天。
    pub(super) mday366: Vec<i64>,
    pub(super) mday365: Vec<i64>,
    /// 这一天是当月倒数第几天 (负数)。
    pub(super) nmday366: Vec<i64>,
    pub(super) nmday365: Vec<i64>,
    /// 周一为 0 的星期, 从任意一天起连续 55 周。
    pub(super) wday: Vec<i64>,
}

pub(super) static MASKS: LazyLock<Masks> = LazyLock::new(build);

/// 去掉下标 `at` 的一项 (闰年表 → 平年表)。
fn without(v: &[i64], at: usize) -> Vec<i64> {
    v.iter()
        .enumerate()
        .filter(|&(i, _)| i != at)
        .map(|(_, &x)| x)
        .collect()
}

fn build() -> Masks {
    const LENS: [i64; 12] = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut m366 = Vec::new();
    let mut mday366 = Vec::new();
    let mut nmday366 = Vec::new();
    for (month, len) in (1..).zip(LENS) {
        m366.extend(std::iter::repeat_n(
            month,
            usize::try_from(len).unwrap_or(0),
        ));
        mday366.extend(1..=len);
        nmday366.extend(-len..0);
    }
    // 多出的 7 天是下一年的 1 月。
    m366.extend(std::iter::repeat_n(1, 7));
    mday366.extend(1..=7);
    nmday366.extend(-31..-24);

    Masks {
        // 平年去掉 2 月 29 日 (下标 59); 倒数表里 2 月是 -29..-1, 去掉 -29 (下标 31)。
        m365: without(&m366, 59),
        mday365: without(&mday366, 59),
        nmday365: without(&nmday366, 31),
        m366,
        mday366,
        nmday366,
        wday: (0..55).flat_map(|_| 0..7).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_match_rrule_go_lengths() {
        let m = &*MASKS;
        assert_eq!(m.m366.len(), 373);
        assert_eq!(m.m365.len(), 372);
        assert_eq!(m.mday366.len(), 373);
        assert_eq!(m.mday365.len(), 372);
        assert_eq!(m.nmday366.len(), 373);
        assert_eq!(m.nmday365.len(), 372);
        assert_eq!(m.wday.len(), 385);
        // 平年 3 月 1 日 (下标 59): 3 月, 第 1 天, 倒数第 31 天。
        assert_eq!((m.m365[59], m.mday365[59], m.nmday365[59]), (3, 1, -31));
        // 平年 2 月 28 日 (下标 58) 是倒数第 1 天。
        assert_eq!(m.nmday365[58], -1);
        assert_eq!(m.nmday366[59], -1);
        assert_eq!(&m.nmday366[366..], &[-31, -30, -29, -28, -27, -26, -25]);
    }
}
