//! 逐个周期产生发生次, 移植自 rrule-go v1.8.2 `rrule.go` 的 `iterInfo` / `rIterator`
//! (MIT, Copyright (c) 2017-2023 Teambition)。
//!
//! 结构与 rrule-go 一一对应, 改动只有:
//! - Go 会越界 panic 的下标 (月内 BYDAY 序号过大, 如 MONTHLY 的 -6FR) 按"这一项不命中"处理;
//! - 小时 / 分 / 秒频率推进时, 若 BYHOUR 等永远对不上, rrule-go 死循环, 这里结束;
//!   找下一个对得上的时钟位置时先逐步试, 不中再解同余方程 (结果相同, 只是快);
//! - 小时 / 分 / 秒频率里没被过滤的一天用 BYSETPOS 选不出位置时, 以后每个周期都选不出, 直接结束;
//! - 连续 [`IDLE_LIMIT`] 个周期没有结果时结束。公历 400 年一循环 (146097 天), 而没有结果的周期
//!   每个至少跨一天 (小时以下频率被过滤掉的那天会直接跳到当天最后一个周期), 所以能产生结果的
//!   规则不会连续空这么多周期; 永远产生不出结果的规则 (如 BYSETPOS 指向不存在的位置)
//!   rrule-go 要逐个周期走到 9999 年, 结果同样是没有。

use std::collections::{HashMap, VecDeque};

use jiff::civil::DateTime;
use jiff::{SignedDuration, ZonedDateTime};

use super::masks::{M365_RANGE, M366_RANGE, MASKS};
use super::rule::{Freq, Rule};
use crate::pim::datetime::go_date;

/// rrule-go `MAXYEAR`。
const MAX_YEAR: i64 = 9999;

/// 连续多少个周期没有结果即认为不会再有 (见模块说明)。
const IDLE_LIMIT: u32 = 400_000;

/// Python 的取模: 结果与除数同号。
fn pymod(a: i64, b: i64) -> i64 {
    a.rem_euclid(b)
}

/// Python 的 `divmod` (除数为正)。
fn divmod(a: i64, b: i64) -> (i64, i64) {
    (a.div_euclid(b), a.rem_euclid(b))
}

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// `a` 在模 `m` 下的逆元 (`a` 与 `m` 互素); `m` 为 1 时是 0。
fn mod_inverse(a: i64, m: i64) -> Option<i64> {
    let (mut old_r, mut r) = (a.rem_euclid(m), m);
    let (mut old_s, mut s) = (1_i64, 0_i64);
    while r != 0 {
        let q = old_r / r;
        (old_r, r) = (r, old_r - q * r);
        (old_s, s) = (s, old_s - q * s);
    }
    (old_r == 1 || m == 1).then(|| old_s.rem_euclid(m))
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in(month: i64, year: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn at(v: &[i64], i: i64) -> Option<i64> {
    v.get(usize::try_from(i).ok()?).copied()
}

fn has(list: &[i64], v: Option<i64>) -> bool {
    v.is_some_and(|v| list.contains(&v))
}

/// Python `list[index]` (负数从末尾数), 越界返回 `None`。
fn py_subscript(list: &[i64], index: i64) -> Option<i64> {
    let len = i64::try_from(list.len()).ok()?;
    at(list, if index < 0 { index + len } else { index })
}

fn wall(year: i64, month: i64, day: i64, h: i64, m: i64, s: i64) -> Option<DateTime> {
    DateTime::new(
        i16::try_from(year).ok()?,
        i8::try_from(month).ok()?,
        i8::try_from(day).ok()?,
        i8::try_from(h).ok()?,
        i8::try_from(m).ok()?,
        i8::try_from(s).ok()?,
        0,
    )
    .ok()
}

/// 周一为 0 的星期。
fn py_weekday(dt: DateTime) -> i64 {
    i64::from(dt.weekday().to_monday_zero_offset())
}

/// rrule-go `iterInfo`: 当前年份 (与月份) 的查表。
#[derive(Default)]
struct YearInfo {
    last_year: i64,
    last_month: i64,
    year_len: i64,
    next_year_len: i64,
    /// Go `firstyday`: 1 月 1 日 0 点经 `time.Date` 落到时区后的墙上时间。
    /// 那一刻被夏令时跳过时不是 0 点, 后面按它推日期 (与 Go 的 `AddDate` 相同)。
    first_yday: Option<DateTime>,
    year_weekday: i64,
    wnomask: Vec<i64>,
    nwdaymask: Vec<i64>,
}

impl YearInfo {
    fn leap(&self) -> bool {
        self.year_len == 366
    }

    fn mrange(&self) -> &'static [i64; 13] {
        if self.leap() {
            &M366_RANGE
        } else {
            &M365_RANGE
        }
    }

    fn mmask(&self, i: i64) -> Option<i64> {
        at(
            if self.leap() {
                &MASKS.m366
            } else {
                &MASKS.m365
            },
            i,
        )
    }

    fn mdaymask(&self, i: i64) -> Option<i64> {
        at(
            if self.leap() {
                &MASKS.mday366
            } else {
                &MASKS.mday365
            },
            i,
        )
    }

    fn nmdaymask(&self, i: i64) -> Option<i64> {
        at(
            if self.leap() {
                &MASKS.nmday366
            } else {
                &MASKS.nmday365
            },
            i,
        )
    }

    /// Go `wdaymask[i]`, 即 `WDAYMASK[yearweekday:][i]`。
    fn wdaymask(&self, i: i64) -> Option<i64> {
        if i < 0 {
            return None;
        }
        at(&MASKS.wday, self.year_weekday + i)
    }

    /// 从下标 `i` 起把一周标进 wnomask, 到下一个周起始日为止。
    fn mark_week(&mut self, mut i: i64, wkst: i64) {
        for _ in 0..7 {
            let Some(slot) = usize::try_from(i)
                .ok()
                .and_then(|k| self.wnomask.get_mut(k))
            else {
                return;
            };
            *slot = 1;
            i += 1;
            if self.wdaymask(i) == Some(wkst) {
                break;
            }
        }
    }

    /// rrule-go `iterInfo.rebuild`。时区换算失败 (年份超出范围) 时返回 `false`。
    fn rebuild(&mut self, year: i64, month: i64, r: &Rule) -> bool {
        if year != self.last_year {
            self.year_len = 365 + i64::from(is_leap(year));
            self.next_year_len = 365 + i64::from(is_leap(year + 1));
            let Some(first) = wall(year, 1, 1, 0, 0, 0).and_then(|w| go_date(w, r.tz())) else {
                return false;
            };
            let first = first.datetime();
            self.first_yday = Some(first);
            self.year_weekday = py_weekday(first);
            if r.by_week_no.is_empty() {
                self.wnomask = Vec::new();
            } else if !self.build_wnomask(year, r) {
                return false;
            }
        }
        if !r.by_n_weekday.is_empty() && (month != self.last_month || year != self.last_year) {
            self.build_nwdaymask(month, r);
        }
        self.last_year = year;
        self.last_month = month;
        true
    }

    fn build_wnomask(&mut self, year: i64, r: &Rule) -> bool {
        let wkst = r.wkst;
        self.wnomask = vec![0; usize::try_from(self.year_len + 7).unwrap_or(0)];
        let first_wkst = pymod(7 - self.year_weekday + wkst, 7);
        let mut no1_wkst = first_wkst;
        let wyear_len = if no1_wkst >= 4 {
            no1_wkst = 0;
            // 一年的天数, 加上从去年借来的几天。
            self.year_len + pymod(self.year_weekday - wkst, 7)
        } else {
            // 一年的天数, 减去留在去年那一周里的几天。
            self.year_len - no1_wkst
        };
        let (div, rem) = divmod(wyear_len, 7);
        let num_weeks = div + rem / 4;
        for &n in &r.by_week_no {
            let n = if n < 0 { n + num_weeks + 1 } else { n };
            if !(0 < n && n <= num_weeks) {
                continue;
            }
            let i = if n > 1 {
                let mut i = no1_wkst + (n - 1) * 7;
                if no1_wkst != first_wkst {
                    i -= 7 - first_wkst;
                }
                i
            } else {
                no1_wkst
            };
            self.mark_week(i, wkst);
        }
        if r.by_week_no.contains(&1) {
            // 明年的第 1 周也看一下。
            let mut i = no1_wkst + num_weeks * 7;
            if no1_wkst != first_wkst {
                i -= 7 - first_wkst;
            }
            if i < self.year_len {
                // 第 1 周若从明年才开始, 不用管。
                self.mark_week(i, wkst);
            }
        }
        if no1_wkst != 0 {
            // 去年的最后一周也看一下。no1_wkst 为 0 时, 要么今年恰好从周起始日开始,
            // 要么第 1 周借了去年的天, 今年里都没有去年最后一周的日子。
            let l_num_weeks = if r.by_week_no.contains(&-1) {
                -1
            } else {
                let Some(l_first) = wall(year - 1, 1, 1, 0, 0, 0).and_then(|w| go_date(w, r.tz()))
                else {
                    return false;
                };
                let l_year_weekday = py_weekday(l_first.datetime());
                let l_no1_wkst = pymod(7 - l_year_weekday + wkst, 7);
                let l_year_len = 365 + i64::from(is_leap(year - 1));
                if l_no1_wkst >= 4 {
                    52 + pymod(l_year_len + pymod(l_year_weekday - wkst, 7), 7) / 4
                } else {
                    52 + pymod(self.year_len - no1_wkst, 7) / 4
                }
            };
            if r.by_week_no.contains(&l_num_weeks) {
                for slot in self
                    .wnomask
                    .iter_mut()
                    .take(usize::try_from(no1_wkst).unwrap_or(0))
                {
                    *slot = 1;
                }
            }
        }
        true
    }

    fn build_nwdaymask(&mut self, month: i64, r: &Rule) {
        let mrange = self.mrange();
        let range_of = |m: i64| Some((at(mrange, m - 1)?, at(mrange, m)?));
        let ranges: Vec<(i64, i64)> = match r.freq {
            Freq::Yearly if r.by_month.is_empty() => vec![(0, self.year_len)],
            Freq::Yearly => r.by_month.iter().filter_map(|&m| range_of(m)).collect(),
            Freq::Monthly => range_of(month).into_iter().collect(),
            _ => Vec::new(),
        };
        if ranges.is_empty() {
            return;
        }
        // WEEKLY 不会走到这里, 不用处理跨年的周。
        self.nwdaymask = vec![0; usize::try_from(self.year_len).unwrap_or(0)];
        for (first, last) in ranges {
            let last = last - 1;
            for w in &r.by_n_weekday {
                let i = if w.n < 0 {
                    let i = last + (w.n + 1) * 7;
                    self.wdaymask(i).map(|d| i - pymod(d - w.weekday, 7))
                } else {
                    let i = first + (w.n - 1) * 7;
                    self.wdaymask(i).map(|d| i + pymod(7 - d + w.weekday, 7))
                };
                // 越界时 Go 会 panic; 这里按这一项不命中处理。
                if let Some(i) = i.filter(|&i| first <= i && i <= last)
                    && let Some(slot) = usize::try_from(i)
                        .ok()
                        .and_then(|k| self.nwdaymask.get_mut(k))
                {
                    *slot = 1;
                }
            }
        }
    }

    /// rrule-go `calcDaySet`: 这个周期覆盖年内哪几天 [start, end)。
    fn day_set(&self, r: &Rule, year: i64, month: i64, day: i64) -> (i64, i64) {
        let year_day = || {
            let range = if is_leap(year) {
                &M366_RANGE
            } else {
                &M365_RANGE
            };
            at(range, month - 1).unwrap_or(0) + day - 1
        };
        match r.freq {
            Freq::Yearly => (0, self.year_len),
            Freq::Monthly => (
                at(self.mrange(), month - 1).unwrap_or(0),
                at(self.mrange(), month).unwrap_or(0),
            ),
            Freq::Weekly => {
                // 这里处理跨年的周。
                let mut i = year_day();
                let (start, mut end) = (i, i + 1);
                for _ in 0..7 {
                    i += 1;
                    if self.wdaymask(i) == Some(r.wkst) {
                        break;
                    }
                    end = i + 1;
                }
                (start, end)
            }
            _ => {
                let i = year_day();
                (i, i + 1)
            }
        }
    }

    /// 下标为 `i` 的那天被规则排除。
    fn excluded(&self, r: &Rule, i: i64) -> bool {
        (!r.by_month.is_empty() && !has(&r.by_month, self.mmask(i)))
            || (!r.by_week_no.is_empty() && at(&self.wnomask, i).unwrap_or(0) == 0)
            || (!r.by_weekday.is_empty() && !has(&r.by_weekday, self.wdaymask(i)))
            || (!self.nwdaymask.is_empty() && at(&self.nwdaymask, i).unwrap_or(0) == 0)
            || ((!r.by_month_day.is_empty() || !r.by_n_month_day.is_empty())
                && !has(&r.by_month_day, self.mdaymask(i))
                && !has(&r.by_n_month_day, self.nmdaymask(i)))
            || (!r.by_year_day.is_empty()
                && if i < self.year_len {
                    !r.by_year_day.contains(&(i + 1))
                        && !r.by_year_day.contains(&(-self.year_len + i))
                } else {
                    !r.by_year_day.contains(&(i + 1 - self.year_len))
                        && !r
                            .by_year_day
                            .contains(&(-self.next_year_len + i - self.year_len))
                })
    }

    /// 年内第 `i` 天的 `h:m:s` 落到时区 (Go `firstyday.AddDate(0, 0, i).Date()` 再 `time.Date`)。
    fn instant(&self, r: &Rule, i: i64, (h, m, s): (i64, i64, i64)) -> Option<ZonedDateTime> {
        let shifted = self
            .first_yday?
            .checked_add(SignedDuration::from_hours(i.checked_mul(24)?))
            .ok()?;
        let date = go_date(shifted, r.tz())?.date();
        go_date(
            wall(
                i64::from(date.year()),
                i64::from(date.month()),
                i64::from(date.day()),
                h,
                m,
                s,
            )?,
            r.tz(),
        )
    }
}

/// rrule-go `rIterator`。
pub(super) struct Iter<'a> {
    r: &'a Rule,
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    weekday: i64,
    ii: YearInfo,
    timeset: Vec<(i64, i64, i64)>,
    count: i64,
    remain: VecDeque<ZonedDateTime>,
    finished: bool,
    idle: u32,
    /// 小时以下频率里一天中落在规则里的时钟位置, 第一次用到时才算 (见 [`Self::clock_steps`])。
    clock_targets: Option<Vec<i64>>,
    /// 时钟位置 → [`Self::clock_steps`] 的结果。
    clock_memo: HashMap<i64, Option<i64>>,
}

impl<'a> Iter<'a> {
    /// rrule-go `RRule.Iterator`。
    pub(super) fn new(r: &'a Rule) -> Self {
        let w = r.wall_start();
        let mut it = Self {
            r,
            year: i64::from(w.year()),
            month: i64::from(w.month()),
            day: i64::from(w.day()),
            hour: i64::from(w.hour()),
            minute: i64::from(w.minute()),
            second: i64::from(w.second()),
            weekday: py_weekday(w),
            ii: YearInfo::default(),
            timeset: Vec::new(),
            count: r.count,
            remain: VecDeque::new(),
            finished: false,
            idle: 0,
            clock_targets: None,
            clock_memo: HashMap::new(),
        };
        if !it.ii.rebuild(it.year, it.month, r) {
            it.finished = true;
        }
        if r.freq < Freq::Hourly {
            it.timeset.clone_from(&r.timeset);
        } else if !(r.freq >= Freq::Hourly
            && !r.by_hour.is_empty()
            && !r.by_hour.contains(&it.hour)
            || r.freq >= Freq::Minutely
                && !r.by_minute.is_empty()
                && !r.by_minute.contains(&it.minute)
            || r.freq >= Freq::Secondly
                && !r.by_second.is_empty()
                && !r.by_second.contains(&it.second))
        {
            it.fill_time_set();
        }
        it
    }

    fn fill_time_set(&mut self) {
        let r = self.r;
        let (h, m, s) = (self.hour, self.minute, self.second);
        self.timeset.clear();
        match r.freq {
            Freq::Hourly => {
                for &mm in &r.by_minute {
                    for &ss in &r.by_second {
                        self.timeset.push((h, mm, ss));
                    }
                }
                self.timeset.sort_unstable();
            }
            Freq::Minutely => {
                for &ss in &r.by_second {
                    self.timeset.push((h, m, ss));
                }
                self.timeset.sort_unstable();
            }
            Freq::Secondly => self.timeset.push((h, m, s)),
            _ => {}
        }
    }

    /// 交出一次结果; 返回 `true` 表示到此结束 (超过 until 或数够了)。
    fn emit(&mut self, res: ZonedDateTime) -> bool {
        if res.timestamp() > self.r.until {
            self.finished = true;
            return true;
        }
        if res.timestamp() >= self.r.dtstart.timestamp() {
            self.remain.push_back(res);
            if self.count != 0 {
                self.count -= 1;
                if self.count == 0 {
                    self.finished = true;
                    return true;
                }
            }
        }
        false
    }

    /// rrule-go `rIterator.generate`: 一个周期一个周期地算, 直到有结果或结束。
    fn generate(&mut self) {
        let r = self.r;
        while self.remain.is_empty() && !self.finished {
            let (start, end) = self.ii.day_set(r, self.year, self.month, self.day);
            let mut filtered = false;
            let mut days = Vec::new();
            for i in start..end {
                if self.ii.excluded(r, i) {
                    filtered = true;
                } else {
                    days.push(i);
                }
            }

            if !r.by_set_pos.is_empty() && !self.timeset.is_empty() {
                let n = i64::try_from(self.timeset.len()).unwrap_or(i64::MAX);
                let mut poslist: Vec<ZonedDateTime> = Vec::new();
                for &pos in &r.by_set_pos {
                    let (day_pos, time_pos) = if pos < 0 {
                        divmod(pos, n)
                    } else {
                        divmod(pos - 1, n)
                    };
                    let Some(i) = py_subscript(&days, day_pos) else {
                        continue;
                    };
                    let Some(&t) = usize::try_from(time_pos)
                        .ok()
                        .and_then(|k| self.timeset.get(k))
                    else {
                        continue;
                    };
                    let Some(res) = self.ii.instant(r, i, t) else {
                        self.finished = true;
                        return;
                    };
                    if !poslist.iter().any(|p| p.timestamp() == res.timestamp()) {
                        poslist.push(res);
                    }
                }
                if poslist.is_empty() && r.freq >= Freq::Hourly && !days.is_empty() {
                    // 小时以下频率每个周期只有一天、时刻数固定, 没被过滤的那天选不出位置,
                    // 以后每个周期都选不出; rrule-go 会一个周期一个周期地走到 9999 年。
                    self.finished = true;
                    return;
                }
                poslist.sort_by_key(ZonedDateTime::timestamp);
                for res in poslist {
                    if self.emit(res) {
                        return;
                    }
                }
            } else {
                for &i in &days {
                    for k in 0..self.timeset.len() {
                        let Some(&t) = self.timeset.get(k) else {
                            break;
                        };
                        let Some(res) = self.ii.instant(r, i, t) else {
                            self.finished = true;
                            return;
                        };
                        if self.emit(res) {
                            return;
                        }
                    }
                }
            }

            if self.remain.is_empty() {
                self.idle += 1;
                if self.idle > IDLE_LIMIT {
                    self.finished = true;
                    return;
                }
            } else {
                self.idle = 0;
            }
            if !self.advance(filtered) {
                self.finished = true;
                return;
            }
        }
    }

    /// 小时 / 分 / 秒频率的推进 (rrule-go `generate` 末尾的三段循环): 时钟每次加一个间隔,
    /// 直到时分秒都落在 BYHOUR / BYMINUTE / BYSECOND 里。返回跨过的天数; 永远对不上时返回 `None`。
    ///
    /// 结果与逐步循环相同, 但逐步走在"每天只命中一两秒"的规则上 (如 BYHOUR=16;BYMINUTE=31 的
    /// SECONDLY, 被过滤的每一天都要走六万步) 太慢: 先逐步试几次, 不中再按同余方程直接求出第一次命中。
    fn advance_clock(&mut self, filtered: bool) -> Option<i64> {
        let r = self.r;
        let interval = r.interval;
        let (modulus, mut pos) = match r.freq {
            Freq::Hourly => (24, self.hour),
            Freq::Minutely => (1440, self.hour * 60 + self.minute),
            _ => (86400, self.hour * 3600 + self.minute * 60 + self.second),
        };
        if filtered {
            // 跳到当天最后一个周期。
            pos += ((modulus - 1 - pos) / interval) * interval;
        }
        let steps = self.clock_steps(pos, modulus)?;
        let total = pos.checked_add(steps.checked_mul(interval)?)?;
        let (day_carry, rest) = divmod(total, modulus);
        match r.freq {
            Freq::Hourly => self.hour = rest,
            Freq::Minutely => (self.hour, self.minute) = (rest / 60, rest % 60),
            _ => {
                (self.hour, self.minute, self.second) = (rest / 3600, rest / 60 % 60, rest % 60);
            }
        }
        Some(day_carry)
    }

    /// 时钟位置 (一天里的第几小时 / 分 / 秒) 是否落在规则里。
    fn clock_matches(&self, p: i64) -> bool {
        let r = self.r;
        let ok = |list: &[i64], v: i64| list.is_empty() || list.contains(&v);
        match r.freq {
            Freq::Hourly => ok(&r.by_hour, p),
            Freq::Minutely => ok(&r.by_hour, p / 60) && ok(&r.by_minute, p % 60),
            _ => {
                ok(&r.by_hour, p / 3600)
                    && ok(&r.by_minute, p / 60 % 60)
                    && ok(&r.by_second, p % 60)
            }
        }
    }

    /// 从 `pos` 起最少加几个间隔 (至少一个) 落在规则里。
    fn clock_steps(&mut self, pos: i64, modulus: i64) -> Option<i64> {
        let a = self.r.interval.rem_euclid(modulus);
        for k in 1..=64 {
            if self.clock_matches((pos + k * a).rem_euclid(modulus)) {
                return Some(k);
            }
        }
        let p = pos.rem_euclid(modulus);
        if let Some(&k) = self.clock_memo.get(&p) {
            return k;
        }
        if self.clock_targets.is_none() {
            let targets = (0..modulus).filter(|&p| self.clock_matches(p)).collect();
            self.clock_targets = Some(targets);
        }
        let targets = self.clock_targets.as_deref().unwrap_or_default();
        // 解 a·k ≡ c − pos (mod modulus), 取各个目标 c 的最小正解。
        let g = gcd(a, modulus);
        let m = modulus / g;
        let inv = mod_inverse(a / g, m)?;
        let k = targets
            .iter()
            .filter_map(|&c| {
                let d = (c - p).rem_euclid(modulus);
                if d % g != 0 {
                    return None;
                }
                let k = (d / g % m) * inv % m;
                Some(if k == 0 { m } else { k })
            })
            .min();
        // 被过滤的日子每天都从同一个位置起步, 记下来不用每天重解。
        self.clock_memo.insert(p, k);
        k
    }

    /// 按频率与间隔推进到下一个周期。返回 `false` 表示到此结束。
    fn advance(&mut self, filtered: bool) -> bool {
        let r = self.r;
        let interval = r.interval;
        let mut fix_day = false;
        match r.freq {
            Freq::Yearly => {
                self.year = self.year.saturating_add(interval);
                if self.year > MAX_YEAR {
                    return false;
                }
                if !self.ii.rebuild(self.year, self.month, r) {
                    return false;
                }
            }
            Freq::Monthly => {
                self.month = self.month.saturating_add(interval);
                if self.month > 12 {
                    let (div, rem) = divmod(self.month, 12);
                    self.month = rem;
                    self.year = self.year.saturating_add(div);
                    if self.month == 0 {
                        self.month = 12;
                        self.year -= 1;
                    }
                    if self.year > MAX_YEAR {
                        return false;
                    }
                }
                if !self.ii.rebuild(self.year, self.month, r) {
                    return false;
                }
            }
            Freq::Weekly => {
                let back = if r.wkst > self.weekday {
                    self.weekday + 1 + (6 - r.wkst)
                } else {
                    self.weekday - r.wkst
                };
                self.day = (self.day - back).saturating_add(interval.saturating_mul(7));
                self.weekday = r.wkst;
                fix_day = true;
            }
            Freq::Daily => {
                self.day = self.day.saturating_add(interval);
                fix_day = true;
            }
            Freq::Hourly | Freq::Minutely | Freq::Secondly => {
                let Some(day_carry) = self.advance_clock(filtered) else {
                    // rrule-go 在这里死循环。
                    return false;
                };
                if day_carry != 0 {
                    self.day = self.day.saturating_add(day_carry);
                    fix_day = true;
                }
                self.fill_time_set();
            }
        }
        if fix_day && self.day > 28 {
            let mut dim = days_in(self.month, self.year);
            if self.day > dim {
                while self.day > dim {
                    self.day -= dim;
                    self.month += 1;
                    if self.month == 13 {
                        self.month = 1;
                        self.year += 1;
                        if self.year > MAX_YEAR {
                            return false;
                        }
                    }
                    dim = days_in(self.month, self.year);
                }
                if !self.ii.rebuild(self.year, self.month, r) {
                    return false;
                }
            }
        }
        true
    }
}

impl Iterator for Iter<'_> {
    type Item = ZonedDateTime;

    /// rrule-go `rIterator.next`。
    fn next(&mut self) -> Option<ZonedDateTime> {
        self.generate();
        self.remain.pop_front()
    }
}
