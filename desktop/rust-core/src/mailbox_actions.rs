//! Typed legacy folder edits and server-side unread pagination. This
//! planner cannot destroy a message or invoke an arbitrary JMAP method.
use crate::{mail_store::{SessionWriteGate,jmap_id},split_id};
use serde_json::{Value,json};
use std::collections::BTreeSet;
const CORE:&str="urn:ietf:params:jmap:core";
const MAIL:&str="urn:ietf:params:jmap:mail";
#[derive(Clone,Copy,PartialEq,Eq,Debug)]
pub enum Error { Name, Cycle, Scope, System, Busy, FolderNotEmpty, HasChildren, Refused, Ambiguous }
pub enum Edit { Create{parent:Option<String>,name:String}, Rename{id:String,name:String}, Move{id:String,parent:Option<String>},
    // User-requested deletion without an implicit email destroy.
    DeleteEmpty{id:String}
}
pub struct Plan {local:String,generation:u64,target:String,ok:&'static str,fail:&'static str,request:Value}
impl Plan {
    pub fn new(gate:&SessionWriteGate,local:&str,generation:u64,edit:Edit)->Result<Self,Error>{
        let (_,account)=split_id(local);
        if !gate.matches_route(local,generation)||!jmap_id(account){return Err(Error::Scope);}
        let mut request=json!({"accountId":account});
        let (target,ok,fail)=match edit {
            Edit::Create{parent,name}=>{
                let mut row=json!({"name":name_for(&name)?,"isSubscribed":true});
                if let Some(parent)=parent {
                    if !jmap_id(&parent){return Err(Error::Scope);}
                    row["parentId"]=json!(parent);
                }
                request["create"]=json!({"new":row});
                ("new".to_owned(),"created","notCreated")
            }
            Edit::Rename{id,name}=>{
                if !jmap_id(&id){return Err(Error::Scope);}
                request["update"]=json!({(&id):{"name":name_for(&name)?}});
                (id,"updated","notUpdated")
            }
            Edit::Move{id,parent}=>{
                if !jmap_id(&id)||parent.as_ref().is_some_and(|p|!jmap_id(p)){return Err(Error::Scope);}
                if parent.as_deref()==Some(id.as_str()){return Err(Error::Cycle);}
                request["update"]=json!({(&id):{"parentId":parent}});
                (id,"updated","notUpdated")
            }
            Edit::DeleteEmpty{id}=>{
                if !jmap_id(&id){return Err(Error::Scope);}
                request["destroy"]=json!([id]);
                request["onDestroyRemoveEmails"]=json!(false);
                (id,"destroyed","notDestroyed")
            }
        };
        Ok(Self{local:local.to_owned(),generation,target,ok,fail,
            request:wire("Mailbox/set","folder-edit",request)})
    }
    pub fn matches(&self,gate:&SessionWriteGate,local:&str,generation:u64)->bool{
        self.local==local&&self.generation==generation&&gate.matches_route(local,generation)
    }
    pub fn wire(&self)->&Value{&self.request}
    pub fn accept(&self,bytes:&[u8])->Result<(),Error>{
        let raw:Value=serde_json::from_slice(bytes).map_err(|_|Error::Ambiguous)?;
        let body=response(&raw,"Mailbox/set","folder-edit",split_id(&self.local).1)?;
        if let Some(error)=body[self.fail].as_object(){
            if error.len()>1||error.len()==1&&!error.contains_key(&self.target){return Err(Error::Ambiguous);}
            if let Some(error)=error.get(&self.target){
                if !body[self.ok].is_null(){return Err(Error::Ambiguous);}
                return Err(match error["type"].as_str(){
                    Some("mailboxHasEmail")=>Error::FolderNotEmpty,
                    Some("mailboxHasChild")=>Error::HasChildren,
                    Some(_)=>Error::Refused,None=>Error::Ambiguous,
                });
            }
        }
        if self.ok=="destroyed" {
            let rows=body[self.ok].as_array().filter(|a|a.len()==1).ok_or(Error::Ambiguous)?;
            if rows[0].as_str()!=Some(self.target.as_str()){return Err(Error::Ambiguous);}
        }else{
            let result=body[self.ok].as_object().filter(|m|m.len()==1).and_then(|m|m.get(&self.target))
                .ok_or(Error::Ambiguous)?;
            if self.ok=="created"&&!result["id"].as_str().is_some_and(jmap_id){return Err(Error::Ambiguous);}
        }
        Ok(())
    }
}
fn name_for(value:&str)->Result<&str,Error>{
    let name=value.trim();
    if name.is_empty()||name.len()>4096||name.contains('/')||name.contains('\0'){Err(Error::Name)}else{Ok(name)}
}
pub(crate) fn wire(method:&str,tag:&str,input:Value)->Value{
    json!({"using":[CORE,MAIL],"methodCalls":[[method,input,tag]]})
}
pub(crate) fn response<'a>(root:&'a Value,method:&str,tag:&str,account:&str)->Result<&'a Value,Error>{
    let Some([first])=root["methodResponses"].as_array().map(Vec::as_slice) else{return Err(Error::Ambiguous);};
    let Some([name,body,label])=first.as_array().map(Vec::as_slice) else{return Err(Error::Ambiguous);};
    if label.as_str()!=Some(tag)||!body.is_object(){return Err(Error::Ambiguous);}
    if name.as_str()==Some("error"){
        return Err(match body["type"].as_str(){
            Some("serverPartialFail")|None=>Error::Ambiguous,
            Some("serverUnavailable"|"rateLimit")=>Error::Busy,
            _=>Error::Refused,
        });
    }
    if name.as_str()!=Some(method)||body["accountId"].as_str()!=Some(account){return Err(Error::Ambiguous);}
    Ok(body)
}
pub(crate) fn unread_ids(body:&Value,count:usize)->Result<BTreeSet<String>,Error>{
    let ids=body["ids"].as_array().filter(|a|a.len()<=count).ok_or(Error::Ambiguous)?;
    let mut out=BTreeSet::new();
    for id in ids{
        let id=id.as_str().filter(|id|jmap_id(id)).ok_or(Error::Ambiguous)?;
        if !out.insert(id.to_owned()){return Err(Error::Ambiguous);}
    }
    Ok(out)
}
pub(crate) fn bulk_accept(body:&Value,ids:&BTreeSet<String>)->Result<usize,Error>{
    let mut proven=BTreeSet::new();
    let updated=body["updated"].as_object().map_or(0,|m|m.len());
    for (key,_) in body["updated"].as_object().into_iter().flatten(){
        if !ids.contains(key)||!proven.insert(key){return Err(Error::Ambiguous);}
    }
    for (key,error) in body["notUpdated"].as_object().into_iter().flatten(){
        if !ids.contains(key)||!proven.insert(key)||!error.is_object(){return Err(Error::Ambiguous);}
    }
    if proven.len()!=ids.len(){return Err(Error::Ambiguous);}
    if updated!=ids.len(){return Err(if updated==0{Error::Refused}else{Error::Ambiguous});}
    Ok(updated)
}

