//! Positional Wails edit shapes translated to the typed same-account JMAP
//! write owner. File pickers and destructive commands remain separate.
use czlmail_core::{pim_store::Kind,pim_write::Edit};
use serde::Deserialize;
use serde_json::{Value,Map,json};
use rusqlite::{Connection,OptionalExtension,params};
use chrono::{NaiveDateTime,TimeZone};
use chrono_tz::Tz;
use std::collections::{BTreeMap,BTreeSet};

#[derive(Debug,Clone,Copy)]
pub enum Error { Shape, Cache, RequiresNativeScheduling }
pub enum Action {
    SaveCalendar{id:String,name:String,color:String},
    CalendarVisible{id:String,visible:bool},
    SaveBook{id:String,name:String},
    MoveContacts{ids:Vec<String>,book:String},
    CreateFolder{parent:String,name:String},
    RenameFile{id:String,name:String},
    MoveFiles{ids:Vec<String>,parent:String},
    SaveEvent(EventForm), SaveContact(Value), SaveTask(TaskForm),
    TaskProgress{id:String,progress:String},
    MoveEvent{id:String,recurrence:String,start:String},
}
pub struct Planned { pub kind:Kind,pub request:Option<Edit>,pub returns_id:bool }

#[derive(Deserialize,Default)]
#[serde(default,rename_all="camelCase")]
pub struct Rule {frequency:String,interval:i64,count:i64,until:String,by_day:Vec<String>,complex:bool}
#[derive(Deserialize)]
pub struct Attendee {name:String,email:String}
#[derive(Deserialize,Default)]
#[serde(default,rename_all="camelCase")]
pub struct EventForm {
    pub account_id:String,
    id:String,calendar_id:String,title:String,description:String,location:String,start:String,end:String,
    all_day:bool,time_zone:String,recurrence:Option<Rule>,alert_minutes:Option<Vec<i64>>,scope:String,
    recurrence_id:String,virtual_location:String,attendees:Option<Vec<Attendee>>,
}
#[derive(Deserialize,Default)]
#[serde(default,rename_all="camelCase")]
pub struct TaskForm {
    pub account_id:String,
    id:String,calendar_id:String,title:String,description:String,due:String,due_all_day:bool,
    priority:i64,completed:bool,progress:String,
}
fn task_progress(props:&mut Value,progress:&str)->Result<(),Error>{
    match progress {
        "completed"=>props["percentComplete"]=json!(100),
        "needs-action"=>props["percentComplete"]=json!(0),
        "in-process"|"failed"|"cancelled"=>{},
        _=>return Err(Error::Shape),
    }
    props["progress"]=json!(progress);Ok(())
}
fn task_patch(id:String,props:Value,returns_id:bool)->Planned{
    Planned {kind:Kind::Event,request:Some(Edit::PatchMany{rows:BTreeMap::from([(id,props)]),
        scheduling:Some(false)}),returns_id}
}
fn save_task(db:&Connection,account:&str,form:TaskForm)->Result<Planned,Error>{
    if account!=form.account_id||form.title.trim().is_empty(){return Err(Error::Shape);}
    let mut props=json!({"title":form.title,"description":form.description,"priority":form.priority,
        "showWithoutTime":form.due_all_day,"due":null,"timeZone":null});
    if !form.due.is_empty(){
        let zone=local_zone();
        props["due"]=json!(parse_local(&form.due,zone)?.format(LOCAL).to_string());
        if !form.due_all_day{props["timeZone"]=json!(zone.to_string());}
    }
    task_progress(&mut props,if form.progress.is_empty(){if form.completed{"completed"}else{"needs-action"}}
        else{&form.progress})?;
    if !form.calendar_id.is_empty(){
        if !czlmail_core::mail_store::jmap_id(&form.calendar_id){return Err(Error::Shape);}
        props["calendarIds"]=json!({(form.calendar_id):true});
    }
    if form.id.is_empty(){
        if props["calendarIds"].is_null(){return Err(Error::Shape);}
        props["@type"]=json!("Task");
        let props=json!(object(props).into_iter().filter(|(_,v)|!v.is_null()).collect::<Map<_,_>>());
        Ok(Planned{kind:Kind::Event,request:Some(Edit::CreateNamed{key:"task",props,scheduling:Some(false)}),returns_id:true})
    }else{
        if !super::native_calendar_clock::is_task(&raw_event(db,account,&form.id)?){return Err(Error::Shape);}
        Ok(task_patch(form.id,props,true))
    }
}
fn object(value:Value)->Map<String,Value> {
    match value {Value::Object(m)=>m,_=>Map::new()}
}
fn normalize_name(name:String,file:bool)->Result<String,Error> {
    let value=name.trim();
    if value.is_empty()||value.len()>1024||value.contains('\0')||
        file&&(value=="."||value==".."||value.contains(['\\','/'])){return Err(Error::Shape);}
    Ok(value.to_owned())
}
fn nullable(value:String)->Option<String>{(!value.is_empty()).then_some(value)}
pub(super) fn update(kind:Kind,id:String,changes:Value,returns_id:bool)->Planned {
    let request=if kind==Kind::Event { Edit::PatchMany {rows:BTreeMap::from([(id,changes)]), scheduling:Some(false)} }
        else {Edit::Update{id,changes}};
    Planned {kind,request:Some(request),returns_id}
}
pub(super) fn create(kind:Kind,key:&'static str,props:Value,returns_id:bool)->Planned {
    let scheduling=(kind==Kind::Event).then_some(false);
    Planned {kind,request:Some(Edit::CreateNamed{key,props,scheduling}),returns_id}
}
fn many(kind:Kind,rows:BTreeMap<String,Value>)->Planned {
    let request=(!rows.is_empty()).then_some(Edit::PatchMany{rows,scheduling:None});
    Planned {kind,request,returns_id:false}
}
pub fn project(db:&Connection,account:&str,action:Action)->Result<Planned,Error> {
    Ok(match action {
        Action::SaveCalendar{id,name,color}=>{
            let name=normalize_name(name,false)?;
            let mut props=json!({"name":name,"color":nullable(color)});
            if id.is_empty(){
                let props=props.as_object_mut().ok_or(Error::Shape)?;
                props.retain(|_,v|!v.is_null());
                props.insert("isVisible".to_owned(),json!(true));
                props.insert("isSubscribed".to_owned(),json!(true));
                create(Kind::Calendar,"cal",json!(props),true)
            } else {update(Kind::Calendar,id,props,true)}
        }
        Action::CalendarVisible{id,visible}=>update(Kind::Calendar,id,json!({"isVisible":visible}),false),
        Action::SaveBook{id,name}=>{
            let name=normalize_name(name,false)?;
            if id.is_empty(){create(Kind::Book,"book",json!({"name":name,"isSubscribed":true}),true)}
            else{update(Kind::Book,id,json!({"name":name}),true)}
        }
        Action::MoveContacts{ids,book}=>{
            if !czlmail_core::mail_store::jmap_id(&book){return Err(Error::Shape);}
            let rows=ids.into_iter().map(|id|(id,json!({"addressBookIds":{(&book):true}}))).collect();
            many(Kind::Contact,rows)
        }
        Action::CreateFolder{parent,name}=>create(Kind::File,"dir",json!({
            "parentId":nullable(parent),"name":normalize_name(name,true)?,
        }),false),
        Action::RenameFile{id,name}=>update(Kind::File,id,json!({"name":normalize_name(name,true)?}),false),
        Action::MoveFiles{ids,parent}=>{
            if ids.iter().any(|id|id==&parent){return Err(Error::Shape);}
            let parent=nullable(parent);
            many(Kind::File,ids.into_iter().map(|id|(id,json!({"parentId":parent}))).collect())
        }
        Action::SaveEvent(form)=>save_event(db,account,form)?,
        Action::SaveContact(form)=>super::original_contact_edits::save(db,account,form)?,
        Action::SaveTask(form)=>save_task(db,account,form)?,
        Action::TaskProgress{id,progress}=>{
            if !super::native_calendar_clock::is_task(&raw_event(db,account,&id)?){return Err(Error::Shape);}
            let mut props=json!({});task_progress(&mut props,&progress)?;task_patch(id,props,false)
        }

        Action::MoveEvent{id,recurrence,start}=>{
            let prior=raw_event(db,account,&id)?;
            let zone=event_zone(&prior);
            let start=parse_local(&start,local_zone())?.with_timezone(&zone).format(LOCAL).to_string();
            if recurrence.is_empty(){update(Kind::Event,id,json!({"start":start}),false)}
            else{override_event(id,&prior,recurrence,json!({"start":start}),false)?}
        }
    })
}
const LOCAL:&str="%Y-%m-%dT%H:%M:%S";
fn local_zone()->Tz { iana_time_zone::get_timezone().ok().and_then(|z|z.parse().ok()).unwrap_or(chrono_tz::UTC) }
fn event_zone(raw:&Value)->Tz {
    if raw["showWithoutTime"].as_bool()!=Some(true){
        if let Some(z)=raw["timeZone"].as_str().and_then(|s|s.parse().ok()){return z;}
    }
    local_zone()
}
fn parse_local(input:&str,zone:Tz)->Result<chrono::DateTime<Tz>,Error>{
    if input.len()!=19{return Err(Error::Shape);}
    let wall=NaiveDateTime::parse_from_str(input,LOCAL).map_err(|_|Error::Shape)?;
    zone.from_local_datetime(&wall).earliest().ok_or(Error::Shape)
}
fn raw_event(db:&Connection,account:&str,id:&str)->Result<Value,Error>{
    let raw:String=db.query_row("SELECT raw_json FROM calendar_events WHERE account_id=?1 AND id=?2",
        params![account,id],|row| row.get(0)).optional().map_err(|_|Error::Cache)?.ok_or(Error::Cache)?;
    serde_json::from_str(&raw).map_err(|_|Error::Cache)
}
fn duration(seconds:i64)->Result<String,Error>{
    if !(0..=315_360_000).contains(&seconds){return Err(Error::Shape);}
    if seconds==0{return Ok("PT0S".to_owned());}
    let mut result=String::from("P");
    let (day,rest)=(seconds/86_400,seconds%86_400);
    if day>0{result.push_str(&format!("{day}D"));}
    if rest>0 {
        result.push('T');
        for (count,unit) in [(rest/3600,'H'),((rest%3600)/60,'M'),(rest%60,'S')] {
            if count>0{result.push_str(&format!("{count}{unit}"));}
        }
    }
    Ok(result)
}
fn recurrence_rule(rule:Option<Rule>)->Result<Value,Error>{
    let Some(rule)=rule.filter(|r|!r.frequency.is_empty()) else{return Ok(Value::Null);};
    if !matches!(rule.frequency.as_str(),"yearly"|"monthly"|"weekly"|"daily"|"hourly"|"minutely"|"secondly")||
        rule.by_day.len()>7||rule.by_day.iter().any(|day|!matches!(day.as_str(),"mo"|"tu"|"we"|"th"|"fr"|"sa"|"su")) {
        return Err(Error::Shape);
    }
    let mut value=json!({"@type":"RecurrenceRule","frequency":rule.frequency});
    if rule.interval>1{value["interval"]=json!(rule.interval);}
    if rule.count>0{value["count"]=json!(rule.count);}
    else if !rule.until.is_empty(){parse_local(&rule.until,local_zone())?;value["until"]=json!(rule.until);}
    if !rule.by_day.is_empty(){
        value["byDay"]=json!(rule.by_day.into_iter().map(|day|json!({"@type":"NDay","day":day})).collect::<Vec<_>>());
    }
    Ok(value)
}
fn override_event(id:String,prior:&Value,recurrence:String,props:Value,returns_id:bool)->Result<Planned,Error>{
    parse_local(&recurrence,local_zone())?;
    let patch=if prior["recurrenceOverrides"].as_object().is_none_or(|x|x.is_empty()){
        json!({"recurrenceOverrides":{(recurrence):props}})
    }else{json!({(format!("recurrenceOverrides/{recurrence}")):props})};
    Ok(update(Kind::Event,id,patch,returns_id))
}
fn save_event(db:&Connection,account:&str,mut input:EventForm)->Result<Planned,Error>{
    if input.account_id!=account||input.title.trim().is_empty(){return Err(Error::Shape);}
    let local=local_zone();
    if input.time_zone.is_empty() && !input.all_day{input.time_zone=local.to_string();}
    let tz=if input.all_day {local}else{input.time_zone.parse().unwrap_or(local)};
    let start=parse_local(&input.start,local)?;
    let end=parse_local(&input.end,local)?;
    let mut seconds=end.timestamp().checked_sub(start.timestamp()).ok_or(Error::Shape)?;
    if seconds<0{return Err(Error::Shape);}
    if input.all_day{seconds=seconds.max(86400);}
    let mut props=json!({"title":input.title,"description":input.description,
        "start":start.with_timezone(&tz).format(LOCAL).to_string(),"duration":duration(seconds)?,
        "showWithoutTime":input.all_day,"timeZone":(!input.all_day).then_some(input.time_zone),
        "locations":null,"virtualLocations":null,"alerts":null,"useDefaultAlerts":false});
    if !input.location.trim().is_empty(){
        props["locations"]=json!({"l1":{"@type":"Location","name":input.location.trim()}});
    }
    if !input.virtual_location.trim().is_empty(){
        props["virtualLocations"]=json!({"v1":{"@type":"VirtualLocation","uri":input.virtual_location.trim()}});
    }
    if let Some(minutes)=input.alert_minutes.filter(|x|!x.is_empty()) {
        if minutes.len()>64{return Err(Error::Shape);}
        let mut alerts=Map::new();
        for (idx,m) in minutes.into_iter().enumerate() {
            let offset=duration(m.checked_mul(60).ok_or(Error::Shape)?.max(0))?;
            alerts.insert(format!("a{}",idx+1),json!({"@type":"Alert","trigger":{"@type":"OffsetTrigger","offset":format!("-{offset}")}}));
        }
        props["alerts"]=json!(alerts);
    }
    if let Some(attendees)=input.attendees {
        if attendees.len()>200{return Err(Error::Shape);}
        let mut unique=BTreeSet::new();
        for attendee in &attendees {
            let email=attendee.email.trim();
            if !email.is_empty()&&(!email.contains('@')||email.bytes().any(|b|b.is_ascii_control())||
                email.len()>320||attendee.name.len()>4096){return Err(Error::Shape);}
            if !email.is_empty(){unique.insert(email.to_lowercase());}
        }
        // An invitation is an external effect. A separately owned native
        // scheduling confirmation must produce this write; a generic ABI
        // call cannot claim the user approved it.
        if !unique.is_empty(){return Err(Error::RequiresNativeScheduling);}
        props["participants"]=Value::Null;
        props["organizerCalendarAddress"]=Value::Null;
    }
    if !input.id.is_empty()&&input.scope=="this"&&!input.recurrence_id.is_empty(){
        let old=raw_event(db,account,&input.id)?;
        let data=object(props).into_iter().filter(|(k,_)|matches!(k.as_str(),"title"|"description"|"start"|"duration"|"locations"))
            .collect::<Map<_,_>>();
        return override_event(input.id,&old,input.recurrence_id,json!(data),true);
    }
    if input.recurrence.as_ref().is_none_or(|r|!r.complex){props["recurrenceRule"]=recurrence_rule(input.recurrence)?;}
    if !input.calendar_id.is_empty(){
        if !czlmail_core::mail_store::jmap_id(&input.calendar_id){return Err(Error::Shape);}
        props["calendarIds"]=json!({(input.calendar_id):true});
    }
    if input.id.is_empty(){
        if props.get("calendarIds").is_none(){return Err(Error::Shape);}
        props["@type"]=json!("Event");
        Ok(create(Kind::Event,"new",json!(object(props).into_iter().filter(|(_,v)|!v.is_null()).collect::<Map<_,_>>()),true))
    } else {Ok(update(Kind::Event,input.id,props,true))}
}
