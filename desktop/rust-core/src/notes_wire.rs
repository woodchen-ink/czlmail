//! Original Notes FileNode wire boundary. Uses the already authenticated
//! PIM port but owns consistency, vault membership and guarded write plans.
use crate::{mail_store::{SessionWriteGate,jmap_id},mail_sync::WireError,native_blob::UploadedBlob,
    pim_store::{DateProjection,Kind},pim_sync::{PimPort,Read,Reply,Support},split_id};
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use std::collections::{BTreeMap,BTreeSet};

const MAX_NODES:usize=100_000;
const MAX_PAGES:usize=1024;
const CORE:&str="urn:ietf:params:jmap:core";
const SET:&str="FileNode/set";

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Error { Unavailable, Locked, Invalid, Drift, Scope, Unsupported, Rejected, Forbidden, Quota, TooLarge, Uncertain, Schema }
impl From<WireError> for Error {
    fn from(error:WireError)->Self {
        match error {WireError::CannotCalculateChanges=>Self::Drift,WireError::Unauthorized=>Self::Forbidden,
            WireError::Stopped=>Self::Locked,_=>Self::Unavailable}
    }
}
#[derive(Clone,Debug,Default,Serialize,Deserialize,PartialEq,Eq)]
#[serde(default,rename_all="camelCase")]
pub struct Node {
    pub id:String,pub parent_id:String,pub name:String,pub directory:bool,pub blob_id:String,
    #[serde(rename="type")] pub media_type:String,pub size:i64,
    #[serde(skip_serializing_if="zero")] pub created:i64,
    #[serde(skip_serializing_if="zero")] pub modified:i64,
}
fn zero(n:&i64)->bool{*n==0}
fn s<'a>(v:&'a Value,k:&str)->&'a str{v[k].as_str().unwrap_or("")}
impl Node {
    pub fn read(v:&Value,clock:&impl DateProjection)->Result<Self,Error>{
        let id=s(v,"id");
        let parent=s(v,"parentId");
        let blob=s(v,"blobId");
        let name=s(v,"name");
        let typed=s(v,"@type");
        let old=s(v,"nodeType");
        if !jmap_id(id)||!parent.is_empty()&&(!jmap_id(parent)||parent==id)||!blob.is_empty()&&!jmap_id(blob)||
            name.is_empty()||name.len()>1024||name.contains('\0'){return Err(Error::Invalid);}
        let directory=typed=="Directory"||matches!(old,"directory"|"folder")||
            (typed.is_empty()&&old.is_empty()&&blob.is_empty());
        let time=|key|clock.unix_rfc3339(s(v,key)).unwrap_or(0).checked_mul(1000).unwrap_or(0);
        Ok(Self{id:id.to_owned(),parent_id:parent.to_owned(),name:name.to_owned(),directory,
            blob_id:blob.to_owned(),media_type:v["mediaType"].as_str().unwrap_or(s(v,"type")).to_owned(),
            size:v["size"].as_i64().unwrap_or(0),created:time("created"),modified:time("modified")})
    }
}
#[derive(Clone)]
pub struct View { local:String,generation:u64,state:String,query_state:String,nodes:BTreeMap<String,Node> }
impl View {
    pub fn state(&self)->&str {&self.state}
    pub fn node(&self,id:&str)->Option<&Node>{self.nodes.get(id)}
    pub fn nodes(&self)->impl Iterator<Item=&Node>{self.nodes.values()}
    pub fn local(&self)->&str{&self.local}
    pub fn generation(&self)->u64{self.generation}
    pub fn matches(&self,local:&str,generation:u64,gate:&SessionWriteGate)->bool {
        self.local==local&&self.generation==generation&&gate.matches_route(local,generation)
    }
    pub fn scoped(&self,root:&str,id:&str)->Result<&Node,Error>{
        let root=self.node(root).filter(|n|n.directory).ok_or(Error::Scope)?;
        let mut item=self.node(id).ok_or(Error::Scope)?;
        let candidate=item;
        let mut seen=BTreeSet::new();
        for _ in 0..128 {
            if !seen.insert(item.id.as_str()){return Err(Error::Scope);}
            if item.id==root.id{return Ok(candidate);}
            item=self.node(&item.parent_id).ok_or(Error::Scope)?;
            if !item.directory{return Err(Error::Scope);}
        }
        Err(Error::Scope)
    }
    pub fn with_delta(
        &self,gate:&SessionWriteGate,port:&mut impl PimPort,clock:&impl DateProjection,
    )->Result<Self,Error>{
        scope(port,gate,&self.local,self.generation)?;
        let mut cursor=self.state.clone();
        let mut ids=BTreeSet::new();
        let mut removed=BTreeSet::new();
        let mut states=BTreeSet::from([cursor.clone()]);
        let mut complete=false;
        for _ in 0..MAX_PAGES {
            scope(port,gate,&self.local,self.generation)?;
            let count=port.max_objects().clamp(1,500);
            let Reply::Delta{state,more,touched,destroyed}=port.read_kind(&self.local,self.generation,Kind::File,
                Read::Changes{cursor:&cursor,max:count})? else{return Err(Error::Drift);};
            for id in touched {
                if removed.contains(&id){return Err(Error::Drift);}
                ids.insert(id);
            }
            for id in destroyed {ids.remove(&id);removed.insert(id);}
            if ids.len()+removed.len()>MAX_NODES{return Err(Error::Invalid);}
            if (more||state!=cursor)&&!states.insert(state.clone()){return Err(Error::Drift);}
            cursor=state;
            if !more{complete=true;break;}
        }
        if !complete{return Err(Error::Drift);}
        let updated=objects(gate,port,clock,&self.local,self.generation,&cursor,ids.into_iter().collect())?;
        if file_state(gate,port,&self.local,self.generation)?!=cursor{return Err(Error::Drift);}
        let mut next=self.clone();
        next.state=cursor;
        for id in removed {next.nodes.remove(&id);}
        next.nodes.extend(updated);
        if next.nodes.len()>MAX_NODES{return Err(Error::Invalid);}
        Ok(next)
    }
}
fn scope(port:&impl PimPort,gate:&SessionWriteGate,account:&str,generation:u64)->Result<(),Error>{
    if !gate.matches_route(account,generation)||!jmap_id(split_id(account).1){return Err(Error::Locked);}
    match port.open_kind(account,generation,Kind::File) {
        Support::Available=>Ok(()),Support::Missing=>Err(Error::Unsupported),Support::Unknown=>Err(Error::Unavailable),
    }
}
pub fn file_state(
    gate:&SessionWriteGate,port:&mut impl PimPort,account:&str,generation:u64,
)->Result<String,Error>{
    scope(port,gate,account,generation)?;
    let Reply::Objects{state,rows}=port.read_kind(account,generation,Kind::File,Read::Cursor)?else{return Err(Error::Drift);};
    if !rows.is_empty(){return Err(Error::Drift);}
    Ok(state)
}
pub fn inspect(
    gate:&SessionWriteGate,port:&mut impl PimPort,clock:&impl DateProjection,
    account:&str,generation:u64,id:&str,
)->Result<(String,Option<Node>),Error>{
    scope(port,gate,account,generation)?;
    if !jmap_id(id){return Err(Error::Invalid);}
    let Reply::Objects{state,rows}=port.read_kind(account,generation,Kind::File,Read::Objects(&[id.to_owned()]))?
        else{return Err(Error::Drift);};
    let node=match rows.as_slice(){
        []=>None,
        [v] if s(v,"id")==id=>Some(Node::read(v,clock)?),
        _=>return Err(Error::Scope),
    };
    Ok((state,node))
}
fn objects(
    gate:&SessionWriteGate,port:&mut impl PimPort,clock:&impl DateProjection,
    account:&str,generation:u64,state:&str,ids:Vec<String>,
)->Result<BTreeMap<String,Node>,Error>{
    let mut out=BTreeMap::new();
    for chunk in ids.chunks(port.max_objects().clamp(1,500)) {
        scope(port,gate,account,generation)?;
        let Reply::Objects{state:seen,rows}=port.read_kind(account,generation,Kind::File,Read::Objects(chunk))?
            else{return Err(Error::Drift);};
        if seen!=state||rows.len()!=chunk.len(){return Err(Error::Drift);}
        for row in rows {
            let node=Node::read(&row,clock)?;
            if !chunk.contains(&node.id)||out.insert(node.id.clone(),node).is_some(){return Err(Error::Scope);}
        }
    }
    Ok(out)
}
pub fn snapshot(
    gate:&SessionWriteGate,port:&mut impl PimPort,clock:&impl DateProjection,account:&str,generation:u64,
)->Result<View,Error>{
    let state=file_state(gate,port,account,generation)?;
    let mut all=BTreeSet::new();
    let mut expected=None;
    let mut done=false;
    for _ in 0..MAX_PAGES{
        scope(port,gate,account,generation)?;
        let Reply::Page{query_state,total,found}=port.read_kind(account,generation,Kind::File,
            Read::Query{position:all.len()})? else{return Err(Error::Drift);};
        let fixed=expected.get_or_insert((query_state.clone(),total));
        if fixed.0!=query_state||fixed.1!=total||total>MAX_NODES||all.len()+found.len()>total||
            found.is_empty()&&all.len()!=total{return Err(Error::Drift);}
        for id in found {if !all.insert(id){return Err(Error::Drift);}}
        if all.len()==total{done=true;break;}
    }
    if !done{return Err(Error::Drift);}
    let nodes=objects(gate,port,clock,account,generation,&state,all.into_iter().collect())?;
    if file_state(gate,port,account,generation)?!=state{return Err(Error::Drift);}
    Ok(View {local:account.to_owned(),generation,state,query_state:expected.ok_or(Error::Drift)?.0,nodes})
}

pub struct CasProof {local:String,generation:u64}
impl CasProof {
    pub(crate) fn probe_payload(local:&str,state:&str)->Value{
        let other=if state=="n"{"sae"}else{"n"};
        wire(split_id(local).1,other,None,"notes-proof")
    }
    pub(crate) fn from_probe(raw:&[u8],local:&str,generation:u64)->Result<Self,Error>{
        let outer:Value=serde_json::from_slice(raw).map_err(|_|Error::Unavailable)?;
        let (method,body)=response(&outer,"notes-proof").map_err(|_|Error::Unavailable)?;
        if method!="error"||s(body,"type")!="stateMismatch"{
            return Err(Error::Unsupported);
        }
        Ok(Self{local:local.to_owned(),generation})
    }
}
pub struct Draft<'a> {
    pub root:&'a str,pub id:Option<&'a str>,pub parent:&'a str,pub name:&'a str,
    pub directory:bool,pub upload:Option<&'a UploadedBlob>,
}
pub struct EditPlan {local:String,generation:u64,state:String,id:Option<String>,payload:Value}
pub struct Commit {pub id:String,pub state:String}
impl EditPlan {
    pub fn prepare(
        view:&View,proof:&CasProof,gate:&SessionWriteGate,draft:Draft<'_>,typed:bool
    )->Result<Self,Error>{
        if proof.local!=view.local||proof.generation!=view.generation||!view.matches(&proof.local,proof.generation,gate){
            return Err(Error::Locked);
        }
        let parent=view.scoped(draft.root,draft.parent)?;
        if !parent.directory||!valid_name(draft.name)||draft.directory&&draft.upload.is_some()||
            !draft.directory&&draft.id.is_none()&&draft.upload.is_none(){return Err(Error::Invalid);}
        if let Some(id)=draft.id{
            if id==draft.root||draft.parent==id{return Err(Error::Scope);}
            let previous=view.scoped(draft.root,id)?;
            if previous.directory!=draft.directory{return Err(Error::Scope);}
            if draft.directory&&view.scoped(id,draft.parent).is_ok(){return Err(Error::Scope);}
        }
        if draft.upload.is_some_and(|b|!b.matches(&view.local,view.generation)){return Err(Error::Scope);}
        let mut args=json!({"name":draft.name,"parentId":draft.parent});
        if let Some(blob)=draft.upload{
            args["blobId"]=json!(blob.blob_id());
            if typed {if let Some(kind)=essence(blob.mime()){args["mediaType"]=json!(kind);}}
            else{args["type"]=json!(blob.mime());}
        }
        if typed && draft.id.is_none(){args["@type"]=json!(if draft.directory{"Directory"}else{"File"});}
        let change=if let Some(id)=draft.id{("update",json!({(id):args}))}else{("create",json!({"note":args}))};
        Ok(Self{local:view.local.clone(),generation:view.generation,state:view.state.clone(),
            id:draft.id.map(str::to_owned),payload:wire(split_id(&view.local).1,&view.state,Some(change),"notes-set")})
    }
    /// Separate root creation corresponding to the original explicit
    /// "bind Notes" gesture. Root name/type/parent are not caller data.
    pub fn prepare_notes_root(
        view:&View,proof:&CasProof,gate:&SessionWriteGate,typed:bool,
    )->Result<Self,Error>{
        if proof.local!=view.local||proof.generation!=view.generation||!view.matches(&proof.local,proof.generation,gate){
            return Err(Error::Locked);
        }
        if view.nodes().any(|n|n.parent_id.is_empty()&&n.name=="Notes"){return Err(Error::Drift);}
        let mut props=json!({"name":"Notes","parentId":null});
        if typed{props["@type"]=json!("Directory");}
        Ok(Self {local:view.local.clone(),generation:view.generation,state:view.state.clone(),id:None,
            payload:wire(split_id(&view.local).1,&view.state,Some(("create",json!({"note":props}))),"notes-set")})
    }
    pub fn matches(&self,gate:&SessionWriteGate,local:&str,generation:u64)->bool{
        self.local==local&&self.generation==generation&&gate.matches_route(local,generation)
    }
    pub fn payload(&self)->&Value{&self.payload}
    pub fn accept(&self,raw:&[u8])->Result<Commit,Error>{
        let outer:Value=serde_json::from_slice(raw).map_err(|_|Error::Uncertain)?;
        let (method,body)=response(&outer,"notes-set")?;
        if method=="error"{return Err(reason(body));}
        if method!=SET||s(body,"accountId")!=split_id(&self.local).1||
            s(body,"oldState")!=self.state||s(body,"newState").is_empty()||s(body,"newState").len()>4096{
            return Err(Error::Uncertain);
        }
        let (success,failure,key)=if let Some(id)=self.id.as_deref(){("updated","notUpdated",id)}
            else{("created","notCreated","note")};
        if let Some(err)=body[failure].as_object(){
            if err.len()>1||err.len()==1&&!err.contains_key(key){return Err(Error::Uncertain);}
            if let Some(err)=err.get(key){
                if body[success].as_object().is_some_and(|m|!m.is_empty()){return Err(Error::Uncertain);}
                return Err(reason(err));
            }
        }
        let values=body[success].as_object().filter(|m|m.len()==1).ok_or(Error::Uncertain)?;
        let accepted=values.get(key).ok_or(Error::Uncertain)?;
        let id=if self.id.is_some(){key}else{s(accepted,"id")};
        if !jmap_id(id){return Err(Error::Uncertain);}
        Ok(Commit{id:id.to_owned(),state:s(body,"newState").to_owned()})
    }
}
fn wire(account:&str,state:&str,patch:Option<(&str,Value)>,label:&str)->Value{
    let mut args=json!({"accountId":account,"ifInState":state});
    if let Some((name,value))=patch {args[name]=value;}
    json!({"using":[CORE,Kind::File.capability()],"methodCalls":[[SET,args,label]]})
}
fn response<'a>(outer:&'a Value,tag:&str)->Result<(&'a str,&'a Value),Error>{
    let Some([line])=outer["methodResponses"].as_array().map(Vec::as_slice) else{return Err(Error::Uncertain);};
    let Some([method,body,call])=line.as_array().map(Vec::as_slice) else{return Err(Error::Uncertain);};
    if call.as_str()!=Some(tag)||!body.is_object(){return Err(Error::Uncertain);}
    Ok((method.as_str().ok_or(Error::Uncertain)?,body))
}
fn reason(body:&Value)->Error{
    match s(body,"type"){
        "stateMismatch"|"alreadyExists"=>Error::Drift,
        "forbidden"|"accountReadOnly"=>Error::Forbidden,"overQuota"=>Error::Quota,
        "tooLarge"|"requestTooLarge"=>Error::TooLarge,"serverPartialFail"=>Error::Uncertain,
        "serverFail"|"serverUnavailable"|"rateLimit"=>Error::Unavailable,
        "invalidProperties" if body["properties"].as_array().is_some_and(|v|v.iter().any(|p|
            matches!(p.as_str(),Some("type"|"@type"|"mediaType"))))=>Error::Schema,
        ""=>Error::Uncertain,
        _=>Error::Rejected,
    }
}
fn valid_name(s:&str)->bool{
    !s.is_empty()&&s.len()<=240&&!matches!(s,"."|"..")&&!s.ends_with('.')&&s.trim()==s&&
        !s.chars().any(|c|c<' '||"/\\<>:\"|?*".contains(c))
}
fn essence(value:&str)->Option<String>{
    let value=value.split(';').next()?.trim().to_ascii_lowercase();
    let (left,right)=value.split_once('/')?;
    let valid=|name:&str|!name.is_empty()&&name.len()<=127&&name.bytes().enumerate().all(|(i,b)|
        b.is_ascii_alphanumeric()||i>0&&b"!#$&-^_.+".contains(&b));
    (valid(left)&&valid(right)).then_some(value)
}

