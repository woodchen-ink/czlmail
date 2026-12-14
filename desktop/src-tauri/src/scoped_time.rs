//! Date boundaries and JSON timestamps for the legacy scoped-search API.
use czlmail_core::Error;
use jiff::{
    Span, Timestamp,
    civil::{Date, DateTime},
    tz::{Offset, TimeZone},
};
use std::sync::LazyLock;

// Like Go time.Local, resolve the OS setting once. Unix Go falls back to UTC
// when no local zone can be loaded. The Windows rule source differs; verify
// that target separately before replacing the Go host.
static LOCAL: LazyLock<TimeZone> = LazyLock::new(TimeZone::system);
const GO_ZERO: i64 = -62_135_596_800;

fn go_date(zone: &TimeZone, civil: DateTime) -> Result<Timestamp, Error> {
    // Match Go time.Date's two-lookups algorithm, not a generic fold or gap
    // policy. First look at the civil fields as UTC. If the candidate lands
    // outside that offset, retry with the offset at the candidate instant.
    let naive = Offset::UTC.to_timestamp(civil).map_err(|_| Error::Query)?;
    let initial = zone.to_offset(naive);
    let candidate = initial.to_timestamp(civil).map_err(|_| Error::Query)?;
    let resolved = zone.to_offset(candidate);
    if initial == resolved {
        Ok(candidate)
    } else {
        resolved.to_timestamp(civil).map_err(|_| Error::Query)
    }
}

pub(super) fn boundary(day: &str, inclusive_end: bool) -> Result<Option<i64>, Error> {
    let day = day.trim();
    if day.len() != 10
        || !day.as_bytes().iter().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
    {
        return Ok(None);
    }
    let Ok(date) = day.parse::<Date>() else {
        return Ok(None);
    };
    let instant = go_date(&LOCAL, date.at(0, 0, 0, 0))?;
    if instant.as_second() == GO_ZERO {
        return Ok(None);
    }
    if !inclusive_end {
        return Ok(Some(instant.as_second()));
    }
    // Go calls AddDate on the resolved value, so a midnight gap or skipped
    // day can change the hour or day before adding one local calendar day.
    let civil = LOCAL
        .to_datetime(instant)
        .checked_add(Span::new().days(1))
        .map_err(|_| Error::Query)?;
    let end = go_date(&LOCAL, civil)?.as_second();
    Ok((end != GO_ZERO).then_some(end))
}

pub(super) fn received_at(epoch: i64) -> Result<String, Error> {
    let instant = Timestamp::from_second(epoch).map_err(|_| Error::Query)?;
    let offset = LOCAL.to_offset(instant);
    let dt = offset.to_datetime(instant);
    if dt.year() < 0 {
        return Err(Error::Query);
    }
    let date = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second()
    );
    if offset == Offset::UTC {
        return Ok(format!("{date}Z"));
    }
    // Go JSON truncates an old sub-minute UTC offset toward zero, but keeps
    // the actual civil second, without rounding the wall clock.
    let zone = offset.seconds() / 60;
    let sign = if zone < 0 { '-' } else { '+' };
    let minutes = zone.unsigned_abs();
    Ok(format!(
        "{date}{sign}{:02}:{:02}",
        minutes / 60,
        minutes % 60
    ))
}
