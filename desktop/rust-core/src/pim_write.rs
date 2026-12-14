//! Scoped original JMAP PIM write plans. Callers produce typed native edits,
//! not arbitrary RPC method names or route endpoints.
use crate::{mail_store::{SessionWriteGate,jmap_id},pim_store::Kind,split_id};
use serde_json::{Map,Value,json};
use std::collections::{BTreeMap,BTreeSet};

const CORE:&str="urn:ietf:params:jmap:core";
const MAX_EDITS:usize=200;
const MAX_PATCH:usize=2<<20;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum EditError { Route, Shape, UnsafeField, Decode, Scope }
pub enum Edit {
    Create(Value),
    CreateNamed {key:&'static str,props:Value,scheduling:Option<bool>},
    PatchMany {rows:BTreeMap<String,Value>,scheduling:Option<bool>},
    Update{ id:String,changes:Value },
    MoveContact {id:String,book:String},
    MoveFile {id:String,parent:Option<String>},
    Destroy {ids:Vec<String>,confirmed:bool},
}
pub struct Plan { kind:Kind,account:String,generation:u64,wire:Value,ids:BTreeSet<String>,op:Operation }
#[derive(Clone,Copy)]
enum Operation {Create,Update,Destroy}
pub struct Receipt {
    pub accepted:Vec<String>,pub rejected:BTreeMap<String,String>,
}
impl Plan {
    pub fn new(
        kind:Kind,account:&str,generation:u64,gate:&SessionWriteGate,edit:Edit,
    )->Result<Self,EditError> {
        if !gate.matches_route(account,generation)||!jmap_id(split_id(account).1) {return Err(EditError::Route);}
        let server=split_id(account).1;
        let mut args=json!({"accountId":server});
        let (ids,op)=match edit {
            Edit::Create(props)=>{
                validate(kind,&props,false)?;
                args["create"]=json!({"new":props});
                (BTreeSet::from(["new".to_owned()]),Operation::Create)
            }
            Edit::CreateNamed{key,props,scheduling}=>{
                if !jmap_id(key)||scheduling.is_some()&&kind!=Kind::Event{return Err(EditError::Shape);}
                validate(kind,&props,false)?;
                args["create"]=json!({(key):props});
                if let Some(flag)=scheduling {args["sendSchedulingMessages"]=json!(flag);}
                (BTreeSet::from([key.to_owned()]),Operation::Create)
            }
            Edit::PatchMany{rows,scheduling}=>{
                if rows.is_empty()||rows.len()>MAX_EDITS||scheduling.is_some()&&kind!=Kind::Event {
                    return Err(EditError::Shape);
                }
                let mut total=0usize;
                for (id,changes) in &rows {
                    if !jmap_id(id){return Err(EditError::Shape);}
                    validate(kind,changes,true)?;
                    total=total.checked_add(changes.to_string().len()).ok_or(EditError::Shape)?;
                    if total>MAX_PATCH{return Err(EditError::Shape);}
                }
                let keys=rows.keys().cloned().collect();
                args["update"]=json!(rows);
                if let Some(flag)=scheduling {args["sendSchedulingMessages"]=json!(flag);}
                (keys,Operation::Update)
            }
            Edit::Update{id,changes}=>{
                if !jmap_id(&id){return Err(EditError::Shape);}
                validate(kind,&changes,true)?;
                args["update"]=json!({(&id):changes});
                (BTreeSet::from([id]),Operation::Update)
            }
            Edit::MoveContact{id,book}=>{
                if kind!=Kind::Contact||!jmap_id(&id)||!jmap_id(&book){return Err(EditError::Shape);}
                args["update"]=json!({(&id):{"addressBookIds":{(book):true}}});
                (BTreeSet::from([id]),Operation::Update)
            }
            Edit::MoveFile{id,parent}=>{
                if kind!=Kind::File||!jmap_id(&id)||parent.as_ref().is_some_and(|p|p==&id||!jmap_id(p)){
                    return Err(EditError::Shape);
                }
                args["update"]=json!({(&id):{"parentId":parent}});
                (BTreeSet::from([id]),Operation::Update)
            }
            Edit::Destroy{ids,confirmed}=>{
                if !confirmed||ids.is_empty()||ids.len()>MAX_EDITS||ids.iter().any(|id|!jmap_id(id)){
                    return Err(EditError::Shape);
                }
                let unique=ids.iter().cloned().collect::<BTreeSet<_>>();
                if unique.len()!=ids.len(){return Err(EditError::Shape);}
                args["destroy"]=json!(ids);
                if kind==Kind::File {args["onDestroyRemoveChildren"]=json!(true);}
                (unique,Operation::Destroy)
            }
        };
        let method=format!("{}/set",kind.wire());
        Ok(Self {kind,account:account.to_owned(),generation,ids,op,
            wire:json!({"using":[CORE,kind.capability()],"methodCalls":[[method,args,"edit"]]})})
    }
    pub fn wire(&self)->&Value {&self.wire}
    pub fn kind(&self)->Kind {self.kind}
    pub fn matches(&self,account:&str,generation:u64)->bool {self.account==account&&self.generation==generation}
    pub fn decode(&self,raw:&[u8])->Result<Receipt,EditError> {
        let parsed:Value=serde_json::from_slice(raw).map_err(|_| EditError::Decode)?;
        let Some([invocation])=parsed["methodResponses"].as_array().map(Vec::as_slice) else{return Err(EditError::Decode);};
        let Some([method,body,tag])=invocation.as_array().map(Vec::as_slice) else{return Err(EditError::Decode);};
        if tag.as_str()!=Some("edit")||method.as_str()!=Some(format!("{}/set", self.kind.wire()).as_str())||
            body["accountId"].as_str()!=Some(split_id(&self.account).1) {return Err(EditError::Decode);}
        let mut confirmed=BTreeSet::new();
        let mut accepted=vec![];
        let (ok,error)=match self.op {
            Operation::Create=>("created","notCreated"),Operation::Update=>("updated","notUpdated"),
            Operation::Destroy=>("destroyed","notDestroyed"),
        };
        if matches!(self.op,Operation::Destroy) {
            for row in body[ok].as_array().into_iter().flatten() {
                let id=row.as_str().filter(|id|self.ids.contains(*id)&&confirmed.insert((*id).to_owned()))
                    .ok_or(EditError::Scope)?;
                accepted.push(id.to_owned());
            }
        } else if let Some(result)=body[ok].as_object() {
            for (id,entry) in result {
                if !self.ids.contains(id)||!confirmed.insert(id.clone()){return Err(EditError::Scope);}
                if matches!(self.op,Operation::Create) {
                    accepted.push(entry["id"].as_str().filter(|id|jmap_id(id)).ok_or(EditError::Decode)?.to_owned());
                } else {accepted.push(id.clone());}
            }
        }
        let mut rejected=BTreeMap::new();
        if let Some(errors)=body[error].as_object() {
            for (id,reason) in errors {
                if !self.ids.contains(id)||!confirmed.insert(id.clone()){return Err(EditError::Scope);}
                let label=reason["type"].as_str().filter(|t| t.len()<100&&t.bytes().all(|b|b.is_ascii_alphanumeric()))
                    .unwrap_or("unknown");
                rejected.insert(id.clone(),label.to_owned());
            }
        }
        if confirmed!=self.ids {return Err(EditError::Decode);}
        Ok(Receipt{accepted,rejected})
    }
}
fn validate(kind:Kind,shape:&Value,patch:bool)->Result<(),EditError> {
    let map: &Map<String,Value>=shape.as_object().filter(|m|!m.is_empty()&&m.len()<=512).ok_or(EditError::Shape)?;
    if shape.to_string().len()>MAX_PATCH{return Err(EditError::Shape);}
    for key in map.keys() {
        if key.len()>512 || key.bytes().any(|b|b.is_ascii_control()) {return Err(EditError::UnsafeField);}
        let top=key.split('/').next().unwrap_or("");
        if !patch&&key.contains('/')||!field(kind,top)||key.split('/').any(|part|part.is_empty()){
            return Err(EditError::UnsafeField);
        }
    }
    Ok(())
}
fn field(kind:Kind,key:&str)->bool {
    match kind {
        Kind::Calendar=>matches!(key,"name"|"description"|"color"|"sortOrder"|"isVisible"|"isSubscribed"|"isDefault"|
            "defaultAlertsWithTime"|"defaultAlertsWithoutTime"),
        Kind::Book=>matches!(key,"name"|"description"|"sortOrder"|"isSubscribed"|"isDefault"),
        Kind::Event=>matches!(key,"@type"|"uid"|"calendarIds"|"title"|"description"|"descriptionContentType"|
            "start"|"timeZone"|"duration"|"showWithoutTime"|"status"|"locations"|"virtualLocations"|"links"|"participants"|"replyTo"|"organizerCalendarAddress"|
            "recurrenceRule"|"recurrenceRules"|"recurrenceOverrides"|"alerts"|"useDefaultAlerts"|"due"|"progress"|
            "percentComplete"|"priority"|"freeBusyStatus"|"privacy"|"sequence"),
        Kind::Contact=>matches!(key,"@type"|"uid"|"kind"|"addressBookIds"|"name"|"nicknames"|"emails"|"phones"|
            "organizations"|"titles"|"addresses"|"onlineServices"|"notes"|"keywords"|"media"|"anniversaries"|
            "members"|"links"|"preferredLanguages"|"version"|"personalInfo"|"updated"),
        Kind::File=>matches!(key,"@type"|"nodeType"|"parentId"|"name"|"blobId"|"type"|"mediaType"|"created"|"modified"),
    }
}
