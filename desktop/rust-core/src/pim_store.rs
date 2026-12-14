//! Original v15 PIM cache transactions. No schema edits or native
//! filesystem/network authority. Kind chooses from five constant tables.
use crate::{Cache,mail_store::{SessionWriteGate,StoreError,jmap_id,require_existing_account}};
use rusqlite::{Connection,OptionalExtension,Transaction,TransactionBehavior,params};
use serde_json::{Value,json};
use std::collections::BTreeSet;

pub const MAX_OBJECTS:usize=100_000;
const CAL:&str="urn:ietf:params:jmap:calendars";
const CONTACT:&str="urn:ietf:params:jmap:contacts";
const FILE:&str="urn:ietf:params:jmap:filenode";

#[derive(Clone,Copy,Debug,PartialEq,Eq,PartialOrd,Ord)]
pub enum Kind { Calendar, Event, Book, Contact, File }
impl Kind {
    pub const ALL:[Self;5]=[Self::Calendar,Self::Event,Self::Book,Self::Contact,Self::File];
    pub fn from_wire(kind:&str)->Option<Self>{Self::ALL.into_iter().find(|k| k.wire()==kind)}
    pub fn wire(self)->&'static str {
        match self {Self::Calendar=>"Calendar",Self::Event=>"CalendarEvent",Self::Book=>"AddressBook",
            Self::Contact=>"ContactCard",Self::File=>"FileNode"}
    }
    pub fn capability(self)->&'static str {
        match self{Self::Calendar|Self::Event=>CAL,Self::Book|Self::Contact=>CONTACT,Self::File=>FILE}
    }
    pub fn container(self)->bool {matches!(self,Self::Calendar|Self::Book)}
    fn table(self)->&'static str {
        match self{Self::Calendar=>"calendars",Self::Event=>"calendar_events",Self::Book=>"address_books",
            Self::Contact=>"contacts",Self::File=>"file_nodes"}
    }
}
pub trait DateProjection {
    fn unix_rfc3339(&self,date:&str)->Option<i64>;
    /// Start and conservative ending index; none represents a series
    /// whose end is not resolved. Raw JSCalendar remains independently stored.
    fn event_span(&self,event:&Value)->(i64,Option<i64>);
}
pub struct Commit {
    pub kind:Kind,pub before:String,pub after:String,pub replace:bool,pub rows:Vec<Value>,pub destroyed:Vec<String>,
}
pub fn state(db:&Connection,account:&str,kind:Kind)->Result<String,StoreError> {
    let cursor=db.query_row("SELECT state FROM sync_state WHERE account_id=?1 AND data_type=?2",
        params![account,kind.wire()],|row| row.get(0)).optional()?;
    Ok(cursor.unwrap_or_default())
}
pub fn apply(
    db:&mut Connection,gate:&SessionWriteGate,account:&str,generation:u64,page:Commit,
    clock:&impl DateProjection,now:i64,
)->Result<(),StoreError> {
    if !gate.matches_route(account,generation) {return Err(StoreError::Stopped);}
    let _permit=gate.permit(account)?;
    Cache::new(db).map_err(|_| StoreError::Schema)?;
    if page.after.is_empty()||page.after.len()>4096||page.rows.len()>MAX_OBJECTS||
        page.destroyed.len()>MAX_OBJECTS||page.kind.container()&&!page.replace {
        return Err(StoreError::Scope);
    }
    let mut seen=BTreeSet::new();
    for row in &page.rows {
        if row.to_string().len()>2*1024*1024 {return Err(StoreError::Scope);}
        if !seen.insert(valid_row_id(row)?) {return Err(StoreError::Scope);}
    }
    for id in &page.destroyed {
        if !jmap_id(id)||!seen.insert(id.as_str()) {return Err(StoreError::Scope);}
    }
    let tx=db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_existing_account(&tx,account)?;
    if state(&tx,account,page.kind)?!=page.before {return Err(StoreError::Stale);}
    let table=page.kind.table();
    if page.replace {tx.execute(&format!("DELETE FROM {table} WHERE account_id=?"),[account])?;}
    for row in &page.rows {write(&tx,account,page.kind,row,clock)?;}
    for id in page.destroyed {
        tx.execute(&format!("DELETE FROM {table} WHERE account_id=?1 AND id=?2"),params![account,id])?;
    }
    tx.execute("INSERT INTO sync_state(account_id,data_type,state,synced_at) VALUES (?1,?2,?3,?4)
        ON CONFLICT(account_id,data_type) DO UPDATE SET state=excluded.state,synced_at=excluded.synced_at",
        params![account,page.kind.wire(),page.after,now])?;
    tx.commit()?;
    Ok(())
}

/// Call only for a complete authenticated Session that explicitly no
/// longer advertises this old capability. Request/role/transport errors
/// never turn into cache deletion.
pub fn drop_unsupported(
    db:&mut Connection,gate:&SessionWriteGate,account:&str,generation:u64,kind:Kind,
)->Result<bool,StoreError> {
    if !gate.matches_route(account,generation) {return Err(StoreError::Stopped);}
    let _permit=gate.permit(account)?;
    Cache::new(db).map_err(|_| StoreError::Schema)?;
    let present:bool=db.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {} WHERE account_id=?)",kind.table()),[account],|r|r.get(0))?;
    if !present&&state(db,account,kind)?.is_empty(){return Ok(false);}
    let tx=db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_existing_account(&tx,account)?;
    tx.execute(&format!("DELETE FROM {} WHERE account_id=?",kind.table()),[account])?;
    tx.execute("DELETE FROM sync_state WHERE account_id=?1 AND data_type=?2",params![account,kind.wire()])?;
    tx.commit()?;
    Ok(true)
}
fn valid_row_id(row:&Value)->Result<&str,StoreError> {
    row["id"].as_str().filter(|id| id.len()<=256 && jmap_id(id)).ok_or(StoreError::Scope)
}
fn string<'a>(row:&'a Value,key:&str)->&'a str {row[key].as_str().unwrap_or("")}
fn int(row:&Value,key:&str)->i64 {row[key].as_i64().unwrap_or(0)}
fn flag(row:&Value,key:&str,default:bool)->bool {row[key].as_bool().unwrap_or(default)}
fn attrs(row:&Value,key:&str)->String {row.get(key).map(Value::to_string).unwrap_or_default()}
fn enabled(v:&Value)->Vec<String> {
    v.as_object().into_iter().flat_map(|o|o.iter()).filter(|(_,on)| on.as_bool()==Some(true))
        .map(|(id,_)|id.clone()).collect()
}
fn write(
    tx:&Transaction<'_>,account:&str,kind:Kind,row:&Value,clock:&impl DateProjection,
)->Result<(),StoreError> {
    let id=valid_row_id(row)?;
    let rights=row["myRights"].to_string();
    let updated=clock.unix_rfc3339(string(row,"updated")).unwrap_or(0);
    match kind {
        Kind::Calendar=>tx.execute("INSERT INTO calendars(account_id,id,name,description,color,sort_order,is_visible,
            is_subscribed,is_default,my_rights,default_alerts_with_time,default_alerts_without_time)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![account,id,string(row,"name"),string(row,"description"),string(row,"color"),int(row,"sortOrder"),
                flag(row,"isVisible",true),flag(row,"isSubscribed",true),flag(row,"isDefault",false),rights,
                attrs(row,"defaultAlertsWithTime"),attrs(row,"defaultAlertsWithoutTime")])?,
        Kind::Book=>tx.execute("INSERT INTO address_books(account_id,id,name,description,sort_order,is_subscribed,is_default,my_rights)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",params![account,id,string(row,"name"),string(row,"description"),
                int(row,"sortOrder"),flag(row,"isSubscribed",true),flag(row,"isDefault",false),rights])?,
        Kind::Event=>{
            let ids=enabled(&row["calendarIds"]);
            let(start,end)=clock.event_span(row);
            let location=lookup_name(&row["locations"]);
            let recurring=row["recurrenceRules"].as_array().is_some_and(|rows| !rows.is_empty())||
                row["recurrenceRule"].is_object()||row["recurrenceOverrides"].as_object().is_some_and(|rows| !rows.is_empty());
            tx.execute("INSERT INTO calendar_events (account_id,id,calendar_ids,uid,title,description,location,
                start_at,end_at,is_all_day,time_zone,is_recurring,status,raw_json,updated_at)
                VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
                ON CONFLICT(account_id,id) DO UPDATE SET calendar_ids=excluded.calendar_ids,uid=excluded.uid,
                title=excluded.title,description=excluded.description,location=excluded.location,start_at=excluded.start_at,
                end_at=excluded.end_at,is_all_day=excluded.is_all_day,time_zone=excluded.time_zone,
                is_recurring=excluded.is_recurring,status=excluded.status,raw_json=excluded.raw_json,updated_at=excluded.updated_at",
                params![account,id,json!(ids).to_string(),string(row,"uid"),string(row,"title"),string(row,"description"),
                    location,start,end,flag(row,"showWithoutTime",false),string(row,"timeZone"),recurring,
                    string(row,"status"),row.to_string(),updated])?
        }
        Kind::Contact=>{
            let c=contact_index(row);
            tx.execute("INSERT INTO contacts (account_id,id,address_book_ids,uid,kind,display_name,sort_name,emails_json,
                phones_json,organization,raw_json,updated_at,search_text,keywords_json,has_photo)
                VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
                ON CONFLICT(account_id,id) DO UPDATE SET address_book_ids=excluded.address_book_ids,
                uid=excluded.uid,kind=excluded.kind,display_name=excluded.display_name,sort_name=excluded.sort_name,
                emails_json=excluded.emails_json,phones_json=excluded.phones_json,organization=excluded.organization,
                raw_json=excluded.raw_json,updated_at=excluded.updated_at,search_text=excluded.search_text,
                keywords_json=excluded.keywords_json,has_photo=excluded.has_photo",
                params![account,id,json!(enabled(&row["addressBookIds"])).to_string(),string(row,"uid"),string(row,"kind"),
                    c.name,c.name.to_lowercase(),c.emails.to_string(),c.phones.to_string(),c.organization,
                    row.to_string(),updated,c.search,c.keywords.to_string(),c.photo])?
        }
        Kind::File=>{
            let parent=row["parentId"].as_str().filter(|s|!s.is_empty());
            if parent.is_some_and(|p| !jmap_id(p)||p==id) {return Err(StoreError::Scope);}
            let blob=string(row,"blobId");
            let version=string(row,"@type");
            let old=string(row,"nodeType");
            let directory=version=="Directory"||matches!(old,"directory"|"folder")||
                (version.is_empty()&&old.is_empty()&&blob.is_empty());
            let filetype=row["type"].as_str().unwrap_or(string(row,"mediaType"));
            tx.execute("INSERT INTO file_nodes(account_id,id,parent_id,name,type,blob_id,size,created_at,modified_at,
                my_rights,raw_json,content_type,role) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
                ON CONFLICT(account_id,id) DO UPDATE SET parent_id=excluded.parent_id,name=excluded.name,
                type=excluded.type,blob_id=excluded.blob_id,size=excluded.size,created_at=excluded.created_at,
                modified_at=excluded.modified_at,my_rights=excluded.my_rights,raw_json=excluded.raw_json,
                content_type=excluded.content_type,role=excluded.role",
                params![account,id,parent,string(row,"name"),if directory{"directory"}else{"file"},blob,int(row,"size"),
                    clock.unix_rfc3339(string(row,"created")).unwrap_or(0),
                    clock.unix_rfc3339(string(row,"modified")).unwrap_or(0),rights,row.to_string(),filetype,string(row,"role")])?
        }
    };
    Ok(())
}
fn lookup_name(map:&Value)->&str {
    map.as_object().into_iter().flat_map(|o|o.values()).map(|n|string(n,"name").trim())
        .find(|s| !s.is_empty()).unwrap_or("")
}
struct Contact<'a> {name:String,organization:&'a str,emails:Value,phones:Value,keywords:Value,search:String,photo:bool}
fn contact_index(row:&Value)->Contact<'_> {
    let organization=lookup_name(&row["organizations"]);
    let mut emails=row["emails"].as_object().into_iter().flat_map(|m|m.values())
        .filter(|entry|!string(entry,"address").trim().is_empty()).collect::<Vec<_>>();
    emails.sort_by_key(|entry| {
        let pref=int(entry,"pref");
        if pref>0 {pref} else if flag(&entry["contexts"],"pref",false){0}else{1000}
    });
    let phones=row["phones"].as_object().into_iter().flat_map(|m|m.values())
        .map(|entry|string(entry,"number").trim()).filter(|number|!number.is_empty()).collect::<Vec<_>>();
    let keywords=enabled(&row["keywords"]);
    let mut name=string(&row["name"],"full").trim().to_owned();
    if name.is_empty() {
        let mut family=Vec::new();
        let mut given=Vec::new();
        for part in row["name"]["components"].as_array().into_iter().flatten() {
            match string(part,"kind") {
                "given"|"given2"=>given.push(string(part,"value")),
                "surname"|"surname2"=>family.push(string(part,"value")),
                _=>(),
            }
        }
        let flat=family.iter().chain(&given).copied().collect::<Vec<_>>().concat();
        name=if flat.chars().any(|c|c>='\u{2e80}') {flat} else {format!("{} {}",given.join(" "),family.join(" "))}.trim().to_owned();
    }
    if name.is_empty(){name=lookup_name(&row["nicknames"]).to_owned();}
    if name.is_empty(){name=organization.to_owned();}
    if name.is_empty(){name=emails.first().map(|entry|string(entry,"address").trim()).unwrap_or("").to_owned();}
    let search=[name.as_str(),organization].into_iter().chain(emails.iter().map(|e|string(e,"address").trim()))
        .chain(phones.iter().copied()).chain(keywords.iter().map(String::as_str)).collect::<Vec<_>>().join(" ").to_lowercase();
    let photo=row["media"].as_object().is_some_and(|m| m.values().any(|e|string(e,"kind")=="photo"));
    let addresses=emails.into_iter().map(|entry| {
        let explicit=string(entry,"label");
        let label=if !explicit.is_empty(){explicit}else if flag(&entry["contexts"],"work",false){"工作"}
            else if flag(&entry["contexts"],"private",false){"私人"}else{""};
        json!({"email":string(entry,"address").trim(),"label":label})
    }).collect::<Vec<_>>();
    Contact {name,organization,emails:if addresses.is_empty(){Value::Null}else{json!(addresses)},
        phones:if phones.is_empty(){Value::Null}else{json!(phones)},keywords:json!(keywords),search,photo}
}
