//! JMAP calendar/contact/files round, same account lease as mail, old v15
//! state and raw row caches. No web/native command is exposed by this code.
use crate::{split_id,mail_store::{SessionWriteGate,StoreError,jmap_id},mail_sync::WireError,
    pim_store::{self,Commit,DateProjection,Kind,MAX_OBJECTS}};
use rusqlite::Connection;
use serde_json::{Value,json};
use std::collections::BTreeSet;

const CORE:&str="urn:ietf:params:jmap:core";
const MAX_PAGES:usize=1024;
const QUERY_PAGE:usize=500;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Support { Available, Missing, Unknown }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum PimError { Write(StoreError), Wire(WireError), Route, Incomplete }
impl From<StoreError> for PimError{fn from(e:StoreError)->Self{Self::Write(e)}}
impl From<WireError> for PimError{fn from(e:WireError)->Self{Self::Wire(e)}}

pub enum Read<'a> {
    Containers,
    Cursor,
    Objects(&'a [String]),
    Query {position:usize},
    Changes {cursor:&'a str,max:usize},
}
impl Read<'_> {
    fn spec(&self,kind:Kind,account:&str)->(String,Value) {
        let (method,args)=match self {
            Self::Containers=>("get",json!({"accountId":account})),
            Self::Cursor=>("get",json!({"accountId":account,"ids":[]})),
            Self::Objects(ids)=>("get",json!({"accountId":account,"ids":ids})),
            Self::Query{position}=>("query",json!({"accountId":account,"position":position,
                "limit":QUERY_PAGE,"calculateTotal":true})),
            Self::Changes {cursor,max}=>("changes",json!({"accountId":account,"sinceState":cursor,"maxChanges":max})),
        };
        (format!("{}/{method}",kind.wire()),args)
    }
    pub fn wire(&self,kind:Kind,account:&str)->Value {
        let (method,args)=self.spec(kind,account);
        json!({"using":[CORE,kind.capability()],"methodCalls":[[method,args,"pim"]]})
    }
    pub fn decode(&self,kind:Kind,account:&str,bytes:&[u8])->Result<Reply,WireError> {
        let outer:Value=serde_json::from_slice(bytes).map_err(|_| WireError::Unexpected)?;
        let Some([result])=outer["methodResponses"].as_array().map(Vec::as_slice) else {return Err(WireError::Unexpected);};
        let Some([name,body,tag])=result.as_array().map(Vec::as_slice) else {return Err(WireError::Unexpected);};
        if tag.as_str()!=Some("pim") {return Err(WireError::Unexpected);}
        if name.as_str()==Some("error") && body["type"].as_str()==Some("cannotCalculateChanges") &&
            matches!(self,Self::Changes {..}) {return Err(WireError::CannotCalculateChanges);}
        if name.as_str()!=Some(self.spec(kind,account).0.as_str()) || body["accountId"].as_str()!=Some(account) {
            return Err(WireError::Unexpected);
        }
        match self {
            Self::Containers|Self::Cursor|Self::Objects(_)=>{
                let state=cursor(&body["state"])?;
                let rows=body["list"].as_array().ok_or(WireError::Unexpected)?;
                let absent=match body.get("notFound") {
                    Some(value) if !value.is_null()=>ids(value,MAX_OBJECTS)?,
                    _=>vec![],
                };
                if rows.len()>MAX_OBJECTS {return Err(WireError::Unexpected);}
                let mut actual=BTreeSet::new();
                for row in rows {
                    let key=row["id"].as_str().filter(|id| jmap_id(id)).ok_or(WireError::Unexpected)?;
                    if !actual.insert(key) {return Err(WireError::Unexpected);}
                }
                for id in &absent {
                    if !actual.insert(id){return Err(WireError::Unexpected);}
                }
                match self {
                    Self::Objects(expected) if actual!=expected.iter().map(String::as_str).collect::<BTreeSet<_>>()=>
                        return Err(WireError::Unexpected),
                    Self::Cursor if !actual.is_empty()=>return Err(WireError::Unexpected),
                    Self::Containers if !absent.is_empty()=>return Err(WireError::Unexpected),
                    _=>(),
                }
                Ok(Reply::Objects{state,rows:rows.clone()})
            }
            Self::Query {position}=>{
                if body["position"].as_u64()!=Some(*position as u64) {return Err(WireError::Unexpected);}
                let total=body["total"].as_u64().and_then(|n| usize::try_from(n).ok())
                    .filter(|n| *n<=MAX_OBJECTS).ok_or(WireError::Unexpected)?;
                Ok(Reply::Page{query_state:cursor(&body["queryState"])?,total,
                    found:ids(&body["ids"],QUERY_PAGE)?})
            }
            Self::Changes {cursor:old,max}=>{
                if body["oldState"].as_str()!=Some(*old) {return Err(WireError::Unexpected);}
                let more=body["hasMoreChanges"].as_bool().ok_or(WireError::Unexpected)?;
                let state=cursor(&body["newState"])?;
                if more&&state==*old {return Err(WireError::Unexpected);}
                let spent=max.saturating_mul(3).min(MAX_OBJECTS);
                let touched=ids(&body["created"],spent)?.into_iter().chain(ids(&body["updated"],spent)?)
                    .collect::<BTreeSet<_>>().into_iter().collect();
                Ok(Reply::Delta{state,more,touched,destroyed:ids(&body["destroyed"],spent)?})
            }
        }
    }
}
fn cursor(v:&Value)->Result<String,WireError> {
    v.as_str().filter(|s|!s.is_empty()&&s.len()<=4096).map(str::to_owned).ok_or(WireError::Unexpected)
}
fn ids(v:&Value,limit:usize)->Result<Vec<String>,WireError> {
    let rows=v.as_array().ok_or(WireError::Unexpected)?;
    if rows.len()>limit {return Err(WireError::Unexpected);}
    let mut found=BTreeSet::new();
    rows.iter().map(|row| {
        let id=row.as_str().filter(|s|s.len()<=256&&jmap_id(s)).ok_or(WireError::Unexpected)?;
        if !found.insert(id) {return Err(WireError::Unexpected);}
        Ok(id.to_owned())
    }).collect()
}
pub enum Reply {
    Objects{state:String,rows:Vec<Value>},
    Page{query_state:String,total:usize,found:Vec<String>},
    Delta{state:String,more:bool,touched:Vec<String>,destroyed:Vec<String>},
}
pub trait PimPort {
    fn open_kind(&self,account:&str,generation:u64,kind:Kind)->Support;
    fn max_objects(&self)->usize;
    fn read_kind(&mut self,account:&str,generation:u64,kind:Kind,read:Read<'_>)->Result<Reply,WireError>;
}

pub fn sync(
    db:&mut Connection,gate:&SessionWriteGate,account:&str,generation:u64,kind:Kind,
    port:&mut impl PimPort,clock:&impl DateProjection,now:i64,
)->Result<bool,PimError> {
    if !gate.matches_route(account,generation)||!jmap_id(split_id(account).1) {return Err(PimError::Route);}
    match port.open_kind(account,generation,kind) {
        Support::Unknown=>return Ok(false),
        Support::Missing=>{
            return Ok(pim_store::drop_unsupported(db,gate,account,generation,kind)?);
        }
        Support::Available=>(),
    }
    let mut before=pim_store::state(db,account,kind)?;
    if before.is_empty()||kind.container() {
        return bootstrap(db,gate,account,generation,kind,before,port,clock,now);
    }
    for _ in 0..MAX_PAGES {
        let limit=port.max_objects().clamp(1,500);
        let reply=match port.read_kind(account,generation,kind,Read::Changes{cursor:&before,max:limit}) {
            Ok(reply)=>reply,
            Err(WireError::CannotCalculateChanges)=>return bootstrap(db,gate,account,generation,kind,before,port,clock,now),
            Err(e)=>return Err(e.into()),
        };
        let Reply::Delta{state,more,touched,destroyed}=reply else {return Err(PimError::Incomplete);};
        let rows=fetch(port,gate,account,generation,kind,&touched)?;
        pim_store::apply(db,gate,account,generation,Commit{kind,before,after:state.clone(),
            replace:false,rows,destroyed},clock,now)?;
        if !more {return Ok(true);}
        before=state;
    }
    Err(PimError::Incomplete)
}
fn bootstrap(
    db:&mut Connection,gate:&SessionWriteGate,account:&str,generation:u64,kind:Kind,before:String,
    port:&mut impl PimPort,clock:&impl DateProjection,now:i64,
)->Result<bool,PimError> {
    let read=if kind.container(){Read::Containers}else{Read::Cursor};
    let Reply::Objects{state,mut rows}=port.read_kind(account,generation,kind,read)?
        else {return Err(PimError::Incomplete);};
    if !kind.container() {
        let mut offset=0usize;
        let mut fixed:Option<(String,usize)>=None;
        let mut all=BTreeSet::new();
        let mut complete=false;
        for _ in 0..MAX_PAGES {
            if !gate.matches_route(account,generation){return Err(PimError::Route);}
            let Reply::Page{query_state,total,found}=port.read_kind(account,generation,kind,Read::Query{position:offset})?
                else {return Err(PimError::Incomplete);};
            let (expected,count)=fixed.get_or_insert((query_state.clone(),total));
            if *expected!=query_state||*count!=total||total>MAX_OBJECTS||
                offset.saturating_add(found.len())>total {return Err(PimError::Incomplete);}
            if found.is_empty()&&offset<total {return Err(PimError::Incomplete);}
            offset+=found.len();
            for id in found { if !all.insert(id) {return Err(PimError::Incomplete);} }
            if offset==total {complete=true;break;}
        }
        if !complete {return Err(PimError::Incomplete);}
        rows=fetch(port,gate,account,generation,kind,&all.into_iter().collect::<Vec<_>>())?;
    }
    pim_store::apply(db,gate,account,generation,Commit{kind,before,after:state,replace:true,rows,destroyed:vec![]},
        clock,now)?;
    Ok(true)
}
fn fetch(
    port:&mut impl PimPort,gate:&SessionWriteGate,account:&str,generation:u64,kind:Kind,ids:&[String],
)->Result<Vec<Value>,PimError> {
    let max=port.max_objects().clamp(1,500);
    let mut rows=vec![];
    for batch in ids.chunks(max) {
        if !gate.matches_route(account,generation) {return Err(PimError::Route);}
        let Reply::Objects{rows:part,..}=port.read_kind(account,generation,kind,Read::Objects(batch))?
            else {return Err(PimError::Incomplete);};
        rows.extend(part);
    }
    Ok(rows)
}
