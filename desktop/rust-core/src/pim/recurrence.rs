//! 重复规则的展开, 结果与 Go 版 (rrule-go) 一致。
//!
//! Go 版用 `github.com/teambition/rrule-go` (python-dateutil 的移植) 展开。rrule crate 校验比它严,
//! 会拒绝 WEEKLY 带 BYMONTHDAY、非 YEARLY 的 BYWEEKNO / BYYEARDAY、单独的 BYSETPOS 等规则,
//! 这些日程就只剩第一次。所以这里逐段移植 rrule-go v1.8.2 的算法 (MIT 许可, 版权
//! Teambition, 见 [`rule`] 文件头), 连同它在夏令时上的取法: 每一次都由墙上时间经 Go
//! `time.Date` 的规则落到事件时区 ([`go_date`](super::datetime::go_date))。
//!
//! 与 rrule-go 不同的只在 Go 版不会正常返回的情况: 下标越界时 Go panic, 这里按不命中处理;
//! 小时 / 分 / 秒频率里 BYHOUR 等永远对不上时 Go 死循环, 永远产生不出结果的规则 Go 要逐个周期
//! 走到 9999 年 (几分钟到几天), 这里提前结束。见 [`iter`]。

mod iter;
mod masks;
mod rule;

use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};

use self::iter::Iter;
use self::rule::{Freq, Options, Rule, WeekdayN};
use super::datetime::parse_local_in;
use super::event::RecurrenceRule;

pub(super) struct Recurrence {
    rule: Rule,
    /// 规则写了 until 且读得懂。
    has_until: bool,
}

impl Recurrence {
    /// 按事件开始时间建规则 (Go `Event.rrule`)。农历等非公历 rscale 无法用公历规则展开,
    /// 返回 `None` 按不重复处理, 而不是算出错误的日期; 规则超出 rrule-go 的取值范围时同样返回 `None`。
    pub(super) fn new(rule: &RecurrenceRule, start: &ZonedDateTime) -> Option<Self> {
        let freq = frequency(&rule.frequency)?;
        if !rule.rscale.is_empty() && !rule.rscale.eq_ignore_ascii_case("gregorian") {
            return None;
        }
        // 认不出的星期名整项跳过 (Go 版同样跳过)。
        let by_weekday = rule
            .by_day
            .iter()
            .filter_map(|d| {
                weekday(&d.day).map(|wd| WeekdayN {
                    weekday: wd,
                    n: d.nth_of_period,
                })
            })
            .collect();
        let by_month = rule
            .by_month
            .iter()
            .filter_map(|m| m.strip_suffix('L').unwrap_or(m).parse().ok())
            .collect();
        let tz: TimeZone = start.time_zone().clone();
        let until = if rule.until.is_empty() {
            None
        } else {
            parse_local_in(&rule.until, &tz).ok()
        };
        let has_until = until.is_some();
        let opts = Options {
            freq,
            dtstart: start.clone(),
            interval: rule.interval,
            wkst: weekday(&rule.first_day_of_week).unwrap_or(0),
            count: rule.count,
            until,
            by_set_pos: rule.by_set_position.clone(),
            by_month,
            by_month_day: rule.by_month_day.clone(),
            by_year_day: rule.by_year_day.clone(),
            by_week_no: rule.by_week_no.clone(),
            by_weekday,
            by_hour: rule.by_hour.clone(),
            by_minute: rule.by_minute.clone(),
            by_second: rule.by_second.clone(),
        };
        Some(Self {
            rule: Rule::new(opts)?,
            has_until,
        })
    }

    /// 有 until 或 count, 能算出全部发生次。
    pub(super) fn bounded(&self) -> bool {
        self.rule.count() > 0 || self.has_until
    }

    /// 全部发生次 (rrule-go `All`); 只对 [`Self::bounded`] 的规则调用。
    pub(super) fn all(&self) -> Vec<ZonedDateTime> {
        Iter::new(&self.rule).collect()
    }

    /// [after, before] 内的发生次 (rrule-go `Between(after, before, true)`):
    /// 依次取, 遇到晚于 `before` 的即停止。
    pub(super) fn between(
        &self,
        after: Timestamp,
        before: Timestamp,
    ) -> impl Iterator<Item = ZonedDateTime> + '_ {
        Iter::new(&self.rule)
            .take_while(move |t| t.timestamp() <= before)
            .filter(move |t| t.timestamp() >= after)
    }
}

fn frequency(s: &str) -> Option<Freq> {
    Some(match s.to_lowercase().as_str() {
        "yearly" => Freq::Yearly,
        "monthly" => Freq::Monthly,
        "weekly" => Freq::Weekly,
        "daily" => Freq::Daily,
        "hourly" => Freq::Hourly,
        "minutely" => Freq::Minutely,
        "secondly" => Freq::Secondly,
        _ => return None,
    })
}

/// 星期名 → rrule-go 的编号 (周一为 0)。
fn weekday(s: &str) -> Option<i64> {
    Some(match s.to_lowercase().as_str() {
        "mo" => 0,
        "tu" => 1,
        "we" => 2,
        "th" => 3,
        "fr" => 4,
        "sa" => 5,
        "su" => 6,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::value::RawValue;

    use crate::pim::datetime::{go_rfc3339, parse_rfc3339};
    use crate::pim::parse_event;

    /// 一条对拍数据: Go 版 (rrule-go v1.8.2) 对同一事件的 `Expand(from, to)` 与 `Span()`。
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct OracleCase {
        name: String,
        event: Box<RawValue>,
        from: String,
        to: String,
        /// ok: 正常返回; panic: Go 越界 panic; hang: Go 死循环; slow: Go 几分钟内跑不完 (后三种没有结果可比)。
        outcome: String,
        #[serde(default)]
        starts: Vec<String>,
        span_start: i64,
        span_end: Option<i64>,
    }

    /// 与 Go 版逐条对拍。数据由 Go 程序生成 (各频率 × 间隔 × BYxxx 组合、COUNT / UNTIL、
    /// WKST、夏令时时区、负序号、月末、闰年, 以及随机组合), 见 testdata/rrule_go_oracle.json。
    #[test]
    fn expand_matches_rrule_go() {
        let cases: Vec<OracleCase> =
            serde_json::from_str(include_str!("../../testdata/rrule_go_oracle.json")).unwrap();
        assert!(cases.len() >= 500, "only {} cases", cases.len());
        let compared = cases.iter().filter(|c| c.outcome == "ok").count();
        // 永远产生不出结果的规则要走到防护上限, 调试构建里单条可达秒级, 分到各线程跑。
        let threads = std::thread::available_parallelism().map_or(4, usize::from);
        let chunk = cases.len().div_ceil(threads);
        let failures: Vec<String> = std::thread::scope(|s| {
            let handles: Vec<_> = cases
                .chunks(chunk)
                .map(|part| s.spawn(move || part.iter().filter_map(check).collect::<Vec<_>>()))
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap())
                .collect()
        });
        assert!(
            failures.is_empty(),
            "{} of {compared} cases differ from Go:\n{}",
            failures.len(),
            failures
                .iter()
                .take(15)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    /// 一条对拍; 与 Go 不同时返回说明。
    fn check(c: &OracleCase) -> Option<String> {
        let e = parse_event(c.event.get()).unwrap();
        let from = parse_rfc3339(&c.from).unwrap().timestamp();
        let to = parse_rfc3339(&c.to).unwrap().timestamp();
        // Go 版 panic / 死循环 / 跑不完的规则只要求这边正常返回。
        let occ = e.expand(from, to).unwrap();
        let span = e.span().unwrap();
        if c.outcome != "ok" {
            return None;
        }
        let got: Vec<String> = occ.iter().map(|o| go_rfc3339(&o.start)).collect();
        if got != c.starts {
            return Some(format!(
                "{}: {}\n  go:   {:?}\n  rust: {:?}",
                c.name,
                c.event.get(),
                c.starts,
                got
            ));
        }
        (span != (c.span_start, c.span_end)).then(|| {
            format!(
                "{}: {}\n  go span:   {:?}\n  rust span: {:?}",
                c.name,
                c.event.get(),
                (c.span_start, c.span_end),
                span
            )
        })
    }
}
