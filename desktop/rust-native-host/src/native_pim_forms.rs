//! Legacy view models computed from original raw JSCalendar/JSContact.
//! Group member IDs and edit rights are resolved within the same cache scope.
use chrono::{TimeZone,Utc};
use rusqlite::{Connection,OptionalExtension,params};
use serde_json::{Value,json};
use std::collections::BTreeSet;

fn text<'a>(value:&'a Value,k:&str)->&'a str {value[k].as_str().unwrap_or("")}
fn rows(value:&Value)->impl Iterator<Item=(&String,&Value)> {
    value.as_object().into_iter().flat_map(|m|m.iter())
}
fn on(value:&Value,key:&str)->bool {value[key].as_bool()==Some(true)}
fn null_list(rows:Vec<Value>)->Value {if rows.is_empty(){Value::Null}else{Value::Array(rows)}}
fn first_on<'a>(value:&'a Value,names:&'static [&'static str])->&'static str {
    names.iter().copied().find(|k|on(value,k)).unwrap_or("")
}
fn first_name(value:&Value)->&str {
    rows(value).map(|(_,v)|text(v,"name")).find(|n|!n.is_empty()).unwrap_or("")
}
fn first_id(value:&Value)->&str {
    rows(value).find(|(_,v)|v.as_bool()==Some(true)).map(|(k,_)|k.as_str()).unwrap_or("")
}
fn date(value:&Value)->String {
    if let Some(raw)=value.as_str(){return raw.chars().take(10).collect();}
    let month=value["month"].as_u64().unwrap_or(0);
    if month==0 {return text(value,"utc").chars().take(10).collect();}
    let day=value["day"].as_u64().unwrap_or(0);
    let year=value["year"].as_u64().unwrap_or(0);
    if year>0 {format!("{year:04}-{month:02}-{day:02}")}else{format!("--{month:02}-{day:02}")}
}

pub fn contact(db:&Connection,account:&str,id:&str)->rusqlite::Result<Value> {
    let (raw,display):(String,String)=db.query_row(
        "SELECT raw_json,display_name FROM contacts WHERE account_id=?1 AND id=?2",params![account,id],
        |r|Ok((r.get(0)?,r.get(1)?)),
    )?;
    let row:Value=serde_json::from_str(&raw).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let kind=match text(&row,"kind"){""=>"individual",actual=>actual};
    let book=first_id(&row["addressBookIds"]);
    let (mut given,mut middle,mut prefix,mut suffix,mut surname)=("","","","",String::new());
    for part in row["name"]["components"].as_array().into_iter().flatten() {
        let val=text(part,"value");
        match text(part,"kind") {
            "title"|"prefix"=>prefix=val,
            "given"=>given=val,
            "given2"|"additional"|"middle"=>middle=val,
            "generation"|"suffix"|"credential"=>suffix=val,
            "surname"|"surname2"=>surname=format!("{surname} {val}").trim().to_owned(),
            _=>(),
        }
    }
    if given.is_empty()&&surname.is_empty()&&kind!="org" {given=text(&row["name"],"full");}
    let organization=rows(&row["organizations"]).next().map(|(_,org)|org).unwrap_or(&Value::Null);
    let (mut role,mut job)=("","");
    for (_,title) in rows(&row["titles"]) {
        if text(title,"kind")=="role" {role=text(title,"name");}
        else if job.is_empty(){job=text(title,"name");}
    }
    let fields=|key:&str,value_key:&str,mobile:bool| rows(&row[key]).filter_map(|(key,field)| {
        let value=text(field,value_key);
        if value.is_empty(){return None;}
        Some(json!({"key":key,"value":value,"context":first_on(&field["contexts"], &["work","private"]),
            "feature":if mobile {first_on(&field["features"],&["mobile","voice","fax","pager","text","video","textphone","main-number"])}else{""},
            "label":text(field,"label")}))
    }).collect::<Vec<_>>();
    let mut addresses=vec![];
    for (key,ad) in rows(&row["addresses"]) {
        let mut parts=json!({"key":key,"context":first_on(&ad["contexts"],&["work","private"]),
            "street":"","locality":"","region":"","postcode":"","country":"","full":text(ad,"full")});
        let mut street=String::new();
        for p in ad["components"].as_array().into_iter().flatten() {
            let component=text(p,"kind");
            let value=text(p,"value");
            match component {
                "name"|"number"|"street"|"direction"|"building"|"floor"|"apartment"|"room"|"subdistrict"|
                    "district"|"block"=>{street=format!("{street} {value}").trim().to_owned();},
                "locality"|"region"|"postcode"|"country"=>parts[component]=json!(value),
                _=>(),
            }
        }
        parts["street"]=json!(street);
        addresses.push(parts);
    }
    let mut links=vec![];
    for (key,service) in rows(&row["onlineServices"]) {
        let uri=match text(service,"uri"){""=>text(service,"user"),url=>url};
        if !uri.is_empty() {
            if text(service,"service")=="网站" {
                links.push(json!({"service":"","uri":uri,"label":text(service,"label"),"link":true}));
            } else {links.push(json!({"key":key,"service":text(service,"service"),"uri":uri,"label":text(service,"label")}));}
        }
    }
    for (key,link) in rows(&row["links"]) {
        let uri=text(link,"uri");
        if !uri.is_empty(){links.push(json!({"key":key,"service":"","uri":uri,"label":text(link,"label"),"link":true}));}
    }
    let anniversaries=rows(&row["anniversaries"]).filter_map(|(key,entry)|{
        let date=date(&entry["date"]);
        (!date.is_empty()).then(||json!({"key":key,"kind":text(entry,"kind"),"date":date}))
    }).collect();
    let info=rows(&row["personalInfo"]).filter_map(|(key,entry)|{
        let value=text(entry,"value");
        (!value.is_empty()).then(||json!({"key":key,"kind":text(entry,"kind"),"value":value,"level":text(entry,"level")}))
    }).collect();
    let keywords=rows(&row["keywords"]).filter(|(_,v)|v.as_bool()==Some(true)).map(|(k,_)|json!(k)).collect();
    let members=rows(&row["members"]).filter(|(_,v)|v.as_bool()==Some(true)).map(|(k,_)|k.as_str())
        .collect::<BTreeSet<_>>();
    let member_ids=if members.is_empty(){vec![]}else{
        let mut stmt=db.prepare_cached("SELECT id,uid FROM contacts WHERE account_id=? AND uid<>'' ORDER BY id")?;
        let ids=stmt.query_map([account],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?
            .collect::<Result<Vec<_>,_>>()?;
        ids.into_iter().filter_map(|(id,uid)|members.contains(uid.as_str()).then(||json!(id))).collect()
    };
    let rights=rights(db,"SELECT my_rights FROM address_books WHERE account_id=?1 AND id=?2",account,book)?;
    // No active URL or hidden reference is placed in an unverified renderer.
    // Actual contact-photo requests are bound via the dedicated owner IPC.
    let has_photo=rows(&row["media"]).any(|(_,entry)|text(entry,"kind")=="photo");
    Ok(json!({"id":id,"uid":text(&row,"uid"),"accountId":account,"addressBookId":book,"kind":kind,
        "prefix":prefix,"given":given,"middle":middle,"surname":surname,"suffix":suffix,
        "nickname":first_name(&row["nicknames"]),"organization":text(organization,"name"),
        "department":text(&organization["units"][0],"name"),"jobTitle":job,"role":role,"emails":null_list(fields("emails","address",false)),
        "phones":null_list(fields("phones","number",true)),"addresses":null_list(addresses),
        "onlineServices":null_list(links),"anniversaries":null_list(anniversaries),"personalInfo":null_list(info),
        "keywords":null_list(keywords),"notes":rows(&row["notes"]).map(|(_,n)|text(n,"note")).find(|n|!n.is_empty()).unwrap_or(""),
        "memberIds":null_list(member_ids),"photo":"","photoUrl":"","photoChanged":false,"hasPhoto":has_photo,
        "displayName":display,"readOnly":rights.is_object()&&!on(&rights,"mayWrite")}))
}
fn rights(db:&Connection,query:&str,account:&str,id:&str)->rusqlite::Result<Value> {
    db.query_row(query,params![account,id],|r|r.get::<_,String>(0)).optional()
        .map(|raw|raw.and_then(|json|serde_json::from_str(&json).ok()).unwrap_or(Value::Null))
}

pub fn event(db:&Connection,account:&str,id:&str,own:&BTreeSet<String>)->rusqlite::Result<Value> {
    let (raw,start,end,place):(String,i64,Option<i64>,String)=db.query_row(
        "SELECT raw_json,start_at,end_at,location FROM calendar_events WHERE account_id=?1 AND id=?2",
        params![account,id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    )?;
    let row:Value=serde_json::from_str(&raw).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let cal=first_id(&row["calendarIds"]);
    let tz=iana_time_zone::get_timezone().ok().and_then(|name|name.parse::<chrono_tz::Tz>().ok())
        .unwrap_or(chrono_tz::UTC);
    let display=|ts:i64|if ts==0{String::new()}else{
        Utc.timestamp_opt(ts,0).single().map(|t|t.with_timezone(&tz).format("%Y-%m-%dT%H:%M:%S").to_string()).unwrap_or_default()
    };
    let mut organizer=text(&row,"organizerCalendarAddress").to_lowercase().trim_start_matches("mailto:").to_owned();
    let mut participants=vec![];
    let mut my_status=String::new();
    for (pid,p) in rows(&row["participants"]) {
        let owner=on(&p["roles"],"owner");
        let email=[text(p,"email"),text(p,"calendarAddress"),text(&p["sendTo"],"imip")]
            .into_iter().map(|v|v.trim_start_matches("mailto:")).find(|v|!v.is_empty()).unwrap_or("");
        let status=text(p,"participationStatus");
        if owner&&organizer.is_empty(){organizer=email.to_lowercase();}
        if !owner&&own.contains(&email.to_lowercase()){my_status=if status.is_empty(){"needs-action"}else{status}.to_owned();}
        participants.push((!owner,json!({"id":pid,"name":text(p,"name"),"email":email,"status":status,
            "role":if owner{"owner"}else{"attendee"}})));
    }
    participants.sort_by_key(|(sort,_)|*sort);
    let is_organizer=participants.is_empty()||own.contains(&organizer);
    let rules=row["recurrenceRules"].as_array().into_iter().flatten().chain(row.get("recurrenceRule"))
        .filter(|r|r.is_object()).collect::<Vec<_>>();
    let recurrence=rules.first().map(|r| {
        let days=r["byDay"].as_array().map(|days|days.iter().map(|d|json!(text(d,"day"))).collect::<Vec<_>>());
        let complex=rules.len()>1 || r["byDay"].as_array().is_some_and(|v|v.iter().any(|d|d["nthOfPeriod"].as_i64().unwrap_or(0)!=0)) ||
            ["byMonthDay","byMonth","byYearDay","byWeekNo","bySetPosition","byHour","byMinute"].into_iter()
                .any(|key|r[key].as_array().is_some_and(|v|!v.is_empty()))||!text(r,"rscale").is_empty()||
            !matches!(text(r,"frequency"),"daily"|"weekly"|"monthly"|"yearly");
        json!({"frequency":text(r,"frequency"),"interval":r["interval"].as_i64().unwrap_or(0),
            "count":r["count"].as_i64().unwrap_or(0),"until":text(r,"until"),"byDay":days,"complex":complex})
    });
    let permissions=rights(db,"SELECT my_rights FROM calendars WHERE account_id=?1 AND id=?2",account,cal)?;
    let readonly=permissions.is_object()&&!on(&permissions,"mayWriteAll")&&!on(&permissions,"mayWriteOwn");
    let url=rows(&row["virtualLocations"]).map(|(_,entry)| text(entry,"uri")).find(|u|
        u.starts_with("https://")||u.starts_with("http://")).unwrap_or("");
    let end=crate::native_calendar_clock::single_end(&row,start).or(end).map(display).unwrap_or_default();
    Ok(json!({"accountId":account,"id":id,"calendarId":cal,"title":text(&row,"title"),"description":text(&row,"description"),
        "location":place,"start":display(start),"end":end,"allDay":on(&row,"showWithoutTime"),"timeZone":text(&row,"timeZone"),
        "recurrence":recurrence,"alertMinutes":crate::native_calendar_clock::alert_minutes(&row),
        "participants":null_list(participants.into_iter().map(|(_,v)|v).collect()),"virtualLocation":url,
        "readOnly":readonly,"organizer":organizer,"isOrganizer":is_organizer,"myStatus":my_status}))
}
