//! 规则的取值检查与预处理, 移植自 rrule-go v1.8.2 `rrule.go` 的 `validateBounds` / `buildRRule`。
//!
//! rrule-go: Copyright (c) 2017-2023 Teambition, MIT License
//! (<https://github.com/teambition/rrule-go/blob/master/LICENSE>)。
//! 它本身移植自 python-dateutil 的 rrule 模块 (BSD 3-Clause / Apache 2.0)。
//!
//! 整数一律用 `i64` (Go 的 `int` 是 64 位); 星期编号同 Python: 周一为 0、周日为 6。

use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ZonedDateTime};

/// 频率, 顺序与 rrule-go 相同 (代码里比较大小)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Freq {
    Yearly,
    Monthly,
    Weekly,
    Daily,
    Hourly,
    Minutely,
    Secondly,
}

/// BYDAY 的一项: 星期与序号 (0 表示每个)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WeekdayN {
    pub(super) weekday: i64,
    pub(super) n: i64,
}

/// rrule-go `ROption` 中用到的部分。
pub(super) struct Options {
    pub(super) freq: Freq,
    pub(super) dtstart: ZonedDateTime,
    pub(super) interval: i64,
    pub(super) wkst: i64,
    pub(super) count: i64,
    pub(super) until: Option<ZonedDateTime>,
    pub(super) by_set_pos: Vec<i64>,
    pub(super) by_month: Vec<i64>,
    pub(super) by_month_day: Vec<i64>,
    pub(super) by_year_day: Vec<i64>,
    pub(super) by_week_no: Vec<i64>,
    pub(super) by_weekday: Vec<WeekdayN>,
    pub(super) by_hour: Vec<i64>,
    pub(super) by_minute: Vec<i64>,
    pub(super) by_second: Vec<i64>,
}

/// 预处理过的规则 (rrule-go `RRule`)。
pub(super) struct Rule {
    pub(super) freq: Freq,
    /// 截到整秒的开始时间。
    pub(super) dtstart: ZonedDateTime,
    pub(super) interval: i64,
    pub(super) wkst: i64,
    pub(super) count: i64,
    pub(super) until: Timestamp,
    pub(super) by_set_pos: Vec<i64>,
    pub(super) by_month: Vec<i64>,
    pub(super) by_month_day: Vec<i64>,
    pub(super) by_n_month_day: Vec<i64>,
    pub(super) by_year_day: Vec<i64>,
    pub(super) by_week_no: Vec<i64>,
    pub(super) by_weekday: Vec<i64>,
    pub(super) by_n_weekday: Vec<WeekdayN>,
    pub(super) by_hour: Vec<i64>,
    pub(super) by_minute: Vec<i64>,
    pub(super) by_second: Vec<i64>,
    /// 日以上频率每天的时刻 (时, 分, 秒), 已排序。
    pub(super) timeset: Vec<(i64, i64, i64)>,
}

impl Rule {
    /// rrule-go `NewRRule`: 超出 RFC 5545 取值范围时返回 `None`。
    pub(super) fn new(arg: Options) -> Option<Self> {
        if !within_bounds(&arg) {
            return None;
        }
        Some(build(arg))
    }

    pub(super) fn count(&self) -> i64 {
        self.count
    }

    pub(super) fn tz(&self) -> &TimeZone {
        self.dtstart.time_zone()
    }

    /// 开始时间的墙上时间。
    pub(super) fn wall_start(&self) -> DateTime {
        self.dtstart.datetime()
    }
}

/// rrule-go `validateBounds`。
fn within_bounds(arg: &Options) -> bool {
    let check = |values: &[i64], lo: i64, hi: i64, plus_minus: bool| {
        values
            .iter()
            .all(|&v| (lo..=hi).contains(&v) || (plus_minus && (-hi..=-lo).contains(&v)))
    };
    check(&arg.by_second, 0, 59, false)
        && check(&arg.by_minute, 0, 59, false)
        && check(&arg.by_hour, 0, 23, false)
        && check(&arg.by_month_day, 1, 31, true)
        && check(&arg.by_year_day, 1, 366, true)
        && check(&arg.by_week_no, 1, 53, true)
        && check(&arg.by_month, 1, 12, false)
        && check(&arg.by_set_pos, 1, 366, true)
        // BYDAY 可以带周序号, 如 +2MO 表示当月 / 当年第二个周一。
        && arg.by_weekday.iter().all(|w| (-53..=53).contains(&w.n))
        && arg.interval >= 0
}

/// rrule-go `buildRRule`。
fn build(mut arg: Options) -> Rule {
    let freq = arg.freq;
    let interval = arg.interval.max(1);
    let count = arg.count.max(0);
    let dtstart = truncate_to_second(&arg.dtstart);
    // 没有 until 时 rrule-go 取开始时间加上 Go 能表示的最长时长 (约 290 年)。
    let until = match &arg.until {
        Some(u) => truncate_to_second(u).timestamp(),
        None => dtstart
            .timestamp()
            .checked_add(SignedDuration::from_nanos(i64::MAX))
            .unwrap_or(Timestamp::MAX),
    };
    let wall = dtstart.datetime();

    if arg.by_week_no.is_empty()
        && arg.by_year_day.is_empty()
        && arg.by_month_day.is_empty()
        && arg.by_weekday.is_empty()
    {
        match freq {
            Freq::Yearly => {
                if arg.by_month.is_empty() {
                    arg.by_month = vec![i64::from(wall.month())];
                }
                arg.by_month_day = vec![i64::from(wall.day())];
            }
            Freq::Monthly => arg.by_month_day = vec![i64::from(wall.day())],
            Freq::Weekly => {
                arg.by_weekday = vec![WeekdayN {
                    weekday: i64::from(wall.weekday().to_monday_zero_offset()),
                    n: 0,
                }];
            }
            _ => {}
        }
    }

    let (by_month_day, by_n_month_day) = (
        arg.by_month_day
            .iter()
            .copied()
            .filter(|&d| d > 0)
            .collect(),
        arg.by_month_day
            .iter()
            .copied()
            .filter(|&d| d < 0)
            .collect(),
    );
    let mut by_weekday = Vec::new();
    let mut by_n_weekday = Vec::new();
    for w in arg.by_weekday {
        if w.n == 0 || freq > Freq::Monthly {
            by_weekday.push(w.weekday);
        } else {
            by_n_weekday.push(w);
        }
    }
    let default_unless = |given: Vec<i64>, below: Freq, value: i8| {
        if !given.is_empty() {
            given
        } else if freq < below {
            vec![i64::from(value)]
        } else {
            Vec::new()
        }
    };
    let by_hour = default_unless(arg.by_hour, Freq::Hourly, wall.hour());
    let by_minute = default_unless(arg.by_minute, Freq::Minutely, wall.minute());
    let by_second = default_unless(arg.by_second, Freq::Secondly, wall.second());

    let mut timeset = Vec::new();
    if freq < Freq::Hourly {
        for &h in &by_hour {
            for &m in &by_minute {
                for &s in &by_second {
                    timeset.push((h, m, s));
                }
            }
        }
        timeset.sort_unstable();
    }

    Rule {
        freq,
        dtstart,
        interval,
        wkst: arg.wkst,
        count,
        until,
        by_set_pos: arg.by_set_pos,
        by_month: arg.by_month,
        by_month_day,
        by_n_month_day,
        by_year_day: arg.by_year_day,
        by_week_no: arg.by_week_no,
        by_weekday,
        by_n_weekday,
        by_hour,
        by_minute,
        by_second,
        timeset,
    }
}

/// Go `Time.Truncate(time.Second)`: 向下取整到秒 (1970 年以前同样向下)。
fn truncate_to_second(t: &ZonedDateTime) -> ZonedDateTime {
    let ts = t.timestamp();
    let mut secs = ts.as_second();
    if ts.subsec_nanosecond() < 0 {
        secs -= 1;
    }
    Timestamp::from_second(secs)
        .unwrap_or(ts)
        .to_zoned_datetime(t.time_zone().clone())
}
