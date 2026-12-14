//! Native JSCalendar time projection, including original recurrence/override
//! display rules. Raw properties remain in the old v15 cache.
use chrono::{DateTime,NaiveDate,NaiveDateTime,TimeZone,Utc};
use chrono_tz::Tz;
use czlmail_core::pim_store::DateProjection;
use regex::Regex;
use serde_json::{Value,json};
use std::{collections::BTreeMap,sync::OnceLock};

const LOCAL:&str="%Y-%m-%dT%H:%M:%S";
const MAX_OCCURRENCES:usize=5000;
const MAX_STEPS:usize=100_000;
const MAX_RULES:usize=16;
const DAY:i64=86_400;
pub struct CalendarClock;
#[cfg(any(target_os="android",target_os="ios"))]
static MOBILE_ZONE:OnceLock<Tz>=OnceLock::new();
#[cfg(any(target_os="android",target_os="ios"))]
pub(crate) fn set_mobile_zone(zone:Tz)->Result<(),()>{
    match MOBILE_ZONE.set(zone){
        Ok(())=>Ok(()),
        Err(requested) if MOBILE_ZONE.get()==Some(&requested)=>Ok(()),
        Err(_)=>Err(()),
    }
}
pub(crate) fn local_zone()->Tz{
    #[cfg(any(target_os="android",target_os="ios"))]
    if let Some(zone)=MOBILE_ZONE.get(){return *zone;}
    iana_time_zone::get_timezone().ok().and_then(|name|name.parse().ok()).unwrap_or(chrono_tz::UTC)
}


fn s<'a>(row:&'a Value,key:&str)->&'a str {row[key].as_str().unwrap_or("")}
fn tz(row:&Value)->Tz {
    if row["showWithoutTime"].as_bool()!=Some(true) &&
        let Ok(z)=s(row,"timeZone").parse::<Tz>() {return z;}
    local_zone()
}
fn local(date:&str,zone:Tz)->Option<DateTime<Tz>> {
    let d=date.trim();
    if let Ok(parsed)=DateTime::parse_from_rfc3339(d) {return Some(parsed.with_timezone(&zone));}
    let time=NaiveDateTime::parse_from_str(d,LOCAL).ok().or_else(|| {
        NaiveDate::parse_from_str(d,"%Y-%m-%d").ok()?.and_hms_opt(0,0,0)
    })?;
    zone.from_local_datetime(&time).earliest()
}
fn duration(text:&str)->Option<i64> {
    static DUR:OnceLock<Result<Regex,regex::Error>>=OnceLock::new();
    let matcher=DUR.get_or_init(|| Regex::new(r"^P(?:(\d+)W)?(?:(\d+)D)?(?:T(?:(\d+)H)?(?:(\d+)M)?(?:(\d+(?:\.\d+)?)S)?)?$"))
        .as_ref().ok()?;
    let normalized=text.trim().to_ascii_uppercase();
    if normalized=="P"||normalized=="PT" {return None;}
    let parts=matcher.captures(&normalized)?;
    let mut seconds=0i64;
    for (i,factor) in [7*DAY,DAY,3600,60,1].into_iter().enumerate() {
        if let Some(value)=parts.get(i+1) {
            let value=value.as_str().split('.').next()?.parse::<i64>().ok()?;
            seconds=seconds.checked_add(value.checked_mul(factor)?)?;
        }
    }
    (seconds<=3650*DAY).then_some(seconds)
}
fn event_duration(row:&Value)->i64 {
    duration(s(row,"duration")).unwrap_or(if row["showWithoutTime"].as_bool()==Some(true){DAY}else{0})
}
fn rules(event:&Value)->Vec<&Value> {
    event["recurrenceRules"].as_array().into_iter().flatten().chain(event.get("recurrenceRule"))
        .filter(|r| r.is_object()).take(MAX_RULES).collect()
}
fn weekdays(day:&str)->Option<&'static str> {
    match day.to_ascii_lowercase().as_str() {
        "mo"=>Some("MO"),"tu"=>Some("TU"),"we"=>Some("WE"),"th"=>Some("TH"),"fr"=>Some("FR"),
        "sa"=>Some("SA"),"su"=>Some("SU"),_=>None,
    }
}
fn recurrence(rule:&Value,start:DateTime<Tz>)->Option<rrule::RRuleSet> {
    let frequency=s(rule,"frequency").to_ascii_uppercase();
    if !matches!(frequency.as_str(),"YEARLY"|"MONTHLY"|"WEEKLY"|"DAILY"|"HOURLY"|"MINUTELY"|"SECONDLY") ||
        !s(rule,"rscale").is_empty()&&!s(rule,"rscale").eq_ignore_ascii_case("gregorian") {
        return None;
    }
    let mut parts=vec![format!("FREQ={frequency}")];
    let interval=rule["interval"].as_i64().unwrap_or(0);
    if interval>0 {parts.push(format!("INTERVAL={interval}"));}
    if let Some(day)=weekdays(s(rule,"firstDayOfWeek")){parts.push(format!("WKST={day}"));}
    let count=rule["count"].as_i64().unwrap_or(0);
    if count>0 {parts.push(format!("COUNT={count}"));}
    else if let Some(until)=local(s(rule,"until"),start.timezone()) {
        parts.push(format!("UNTIL={}",until.with_timezone(&Utc).format("%Y%m%dT%H%M%SZ")));
    }
    let days=rule["byDay"].as_array().into_iter().flatten().take(128).filter_map(|value| {
        let day=weekdays(s(value,"day"))?;
        let nth=value["nthOfPeriod"].as_i64().unwrap_or(0);
        Some(if nth==0 {day.to_owned()} else {format!("{nth}{day}")})
    }).collect::<Vec<_>>();
    if !days.is_empty(){parts.push(format!("BYDAY={}",days.join(",")));}
    let months=rule["byMonth"].as_array().into_iter().flatten().take(24).filter_map(|v|
        v.as_str()?.trim_end_matches('L').parse::<u16>().ok()).filter(|n|(1..=12).contains(n))
        .map(|n|n.to_string()).collect::<Vec<_>>();
    if !months.is_empty(){parts.push(format!("BYMONTH={}",months.join(",")));}
    for (field,key) in [("byMonthDay","BYMONTHDAY"),("byYearDay","BYYEARDAY"),("byWeekNo","BYWEEKNO"),
        ("byHour","BYHOUR"),("byMinute","BYMINUTE"),("bySecond","BYSECOND"),("bySetPosition","BYSETPOS")]
    {
        let values=rule[field].as_array().into_iter().flatten().take(512).filter_map(Value::as_i64)
            .map(|n|n.to_string()).collect::<Vec<_>>();
        if !values.is_empty() {parts.push(format!("{key}={}",values.join(",")));}
    }
    format!("DTSTART;TZID={}:{}\nRRULE:{}",start.timezone(),start.format("%Y%m%dT%H%M%S"),parts.join(";"))
        .parse().ok()
}
impl DateProjection for CalendarClock {
    fn unix_rfc3339(&self,date:&str)->Option<i64> {DateTime::parse_from_rfc3339(date).ok().map(|v|v.timestamp())}
    fn event_span(&self,row:&Value)->(i64,Option<i64>) {
        let zone=tz(row);
        let Some(start)=local(s(row,"start"),zone) else {return (0,Some(0));};
        let mut last=start.timestamp();
        for rule in rules(row) {
            let count=rule["count"].as_i64().unwrap_or(0);
            if count>500 || count==0&&(s(rule,"until").is_empty()||matches!(s(rule,"frequency"),"secondly"|"minutely")) {return (start.timestamp(),None);}
            let Some(set)=recurrence(rule,start) else {return (start.timestamp(),None);};
            let result=set.all(MAX_OCCURRENCES as u16);
            if result.limited {return (start.timestamp(),None);}
            if let Some(s)=result.dates.last() {last=last.max(s.timestamp());}
        }
        for key in row["recurrenceOverrides"].as_object().into_iter().flat_map(|o|o.keys()).take(MAX_OCCURRENCES) {
            if let Some(date)=local(key,zone) {last=last.max(date.timestamp());}
        }
        (start.timestamp(),last.checked_add(event_duration(row)))
    }
}

pub fn is_task(row:&Value)->bool {
    let kind=s(row,"@type");
    kind.eq_ignore_ascii_case("task") || (kind!="Event" &&
        (!s(row,"progress").is_empty()||!s(row,"due").is_empty()||row["percentComplete"].is_number()))
}
pub fn occurrences(account:&str,event:&Value,from:i64,to:i64)->Vec<(i64,Value)> {
    if from>=to || to.saturating_sub(from)>400*DAY || is_task(event){return vec![];}
    let zone=tz(event);
    let Some(start)=local(s(event,"start"),zone) else {return vec![];};
    let dur=event_duration(event);
    let pattern=rules(event);
    let overrides=event["recurrenceOverrides"].as_object();
    let recurring=!pattern.is_empty()||overrides.is_some_and(|v| !v.is_empty());
    let mut starts=BTreeMap::from([(s(event,"start").to_owned(),start.timestamp())]);
    if recurring {
        let floor=from.saturating_sub(dur).saturating_sub(1);
        for rule in pattern {
            let Some(set)=recurrence(rule,start) else {continue;};
            let mut matches=0usize;
            for candidate in (&set.limit()).into_iter().take(MAX_STEPS) {
                let t=candidate.timestamp();
                if t>to {break;}
                if t<floor {continue;}
                if matches>=MAX_OCCURRENCES {break;}
                let key=candidate.with_timezone(&zone).format(LOCAL).to_string();
                starts.insert(key,t);
                matches+=1;
            }
        }
        if let Some(overrides)=overrides {
            for key in overrides.keys().take(MAX_OCCURRENCES) {
                if let Some(time)=local(key,zone){starts.entry(key.clone()).or_insert(time.timestamp());}
            }
        }
    }
    let mut result=vec![];
    let ids=event["calendarIds"].as_object().into_iter().flat_map(|map|map.iter())
        .filter(|(_,on)|on.as_bool()==Some(true)).map(|(key,_)|key).collect::<Vec<_>>();
    let place=event["locations"].as_object().into_iter().flat_map(|m|m.values())
        .map(|v|s(v,"name").trim()).find(|v|!v.is_empty()).unwrap_or("");
    for (key,original) in starts {
        let patch=overrides.and_then(|m|m.get(&key));
        if patch.is_some_and(|row|row["excluded"].as_bool()==Some(true)){continue;}
        let start=patch.and_then(|row|local(s(row,"start"),zone)).map_or(original,|value|value.timestamp());
        let length=patch.and_then(|row|duration(s(row,"duration"))).unwrap_or(dur);
        let Some(end)=start.checked_add(length) else {continue;};
        if start>=to || end.max(start.saturating_add(1))<=from {continue;}
        let Some(start_wire)=Utc.timestamp_opt(start,0).single() else {continue;};
        let Some(end_wire)=Utc.timestamp_opt(end,0).single() else {continue;};
        let title=patch.and_then(|r|r["title"].as_str()).unwrap_or(s(event,"title"));
        result.push((start,json!({"accountId":account,"eventId":s(event,"id"),
             "recurrenceId":if recurring{key.as_str()}else{""},
             "title":title,"location":place,"start":start_wire.with_timezone(&zone).to_rfc3339(),
             "end":end_wire.with_timezone(&zone).to_rfc3339(),"allDay":event["showWithoutTime"].as_bool().unwrap_or(false),
             "calendarIds":ids,"recurring":recurring,"status":s(event,"status")})));
    }
    result.sort_by_key(|(time,_)|*time);
    result
}

pub fn single_end(row:&Value,start:i64)->Option<i64> {
    if start==0 {return None;}
    start.checked_add(event_duration(row))
}
pub fn alert_minutes(row:&Value)->Option<Vec<i64>> {
    let entries=row["alerts"].as_object()?;
    let mut minutes=entries.values().filter_map(|alert|{
        let trigger=&alert["trigger"];
        if trigger["relativeTo"].as_str()==Some("end"){return None;}
        let offset=trigger["offset"].as_str()?.strip_prefix('-')?;
        duration(offset).map(|n|n/60).filter(|n|*n>=0)
    }).collect::<Vec<_>>();
    minutes.sort_unstable();
    Some(minutes)
}

pub fn task_item(account:&str,task:&Value,now:DateTime<Utc>)->Value {
    let mine=local_zone();
    let zone=tz(task);
    let due=s(task,"due");
    let recurring=!rules(task).is_empty()||task["recurrenceOverrides"].as_object().is_some_and(|v|!v.is_empty());
    let mut display=local(due,zone).map(|v|v.with_timezone(&mine).format(LOCAL).to_string()).unwrap_or_default();
    if recurring&&!due.is_empty(){
        let day=now.with_timezone(&mine).date_naive();
        if let (Some(start),Some(next))=(day.and_hms_opt(0,0,0).and_then(|d|mine.from_local_datetime(&d).earliest()),
                day.succ_opt().and_then(|d|d.and_hms_opt(0,0,0)).and_then(|d|mine.from_local_datetime(&d).earliest())) {
            let mut envelope=task.clone();
            envelope["@type"]=json!("Event");envelope["start"]=json!(due);envelope["duration"]=json!("PT0S");
            if let Some((at,_))=occurrences(account,&envelope,start.timestamp().saturating_sub(1),next.timestamp().saturating_add(1))
                .into_iter().find(|(at,_)|*at>=start.timestamp()&&*at<=next.timestamp()){
                if let Some(time)=mine.timestamp_opt(at,0).single(){display=time.format(LOCAL).to_string();}
            }
        }
    }
    let calendar=task["calendarIds"].as_object().and_then(|map|map.iter().find(|(_,value)|value.as_bool()==Some(true)))
        .map(|(k,_)|k.as_str()).unwrap_or("");
    let progress=s(task,"progress");
    json!({"accountId":account,"id":s(task,"id"),"calendarId":calendar,"title":s(task,"title"),
        "description":s(task,"description"),"due":display,"dueAllDay":task["showWithoutTime"].as_bool().unwrap_or(false),
        "completed":matches!(progress,"completed"|"cancelled"),"progress":if progress.is_empty(){"needs-action"}else{progress},
        "priority":task["priority"].as_i64().unwrap_or(0),"updated":s(task,"updated"),"recurring":recurring})
}
