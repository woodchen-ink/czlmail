//! Original durable Notes records, operating on the same profile
//! partition and v1 SQLite record schema. No remote or filesystem picker.
use rusqlite::{Connection,OptionalExtension,Transaction,TransactionBehavior,params};
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use sha2::{Digest,Sha256};
use std::{collections::{BTreeMap,BTreeSet},sync::atomic::{AtomicBool,Ordering}};

const MAX_TEXT:usize=4<<20;
const MAX_RECORDS:usize=40_000;
const MAX_TOTAL:usize=160<<20;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Error { Disabled, Revision, Conflict, Invalid, NotFound, Unavailable, Storage }
impl Error {
    pub fn wire(self)->&'static str {
        match self {Self::Disabled=>"2200 notes_disabled",Self::Revision=>"2201 note_revision_mismatch",
            Self::Conflict=>"2202 note_conflict",Self::Invalid=>"2203 note_invalid_input",Self::NotFound=>"2204 note_not_found",
            Self::Unavailable=>"2205 notes_unavailable",Self::Storage=>"2206 note_storage_failed"}
    }
}
impl From<rusqlite::Error> for Error {fn from(_:rusqlite::Error)->Self {Self::Storage}}
impl From<serde_json::Error> for Error {fn from(_:serde_json::Error)->Self {Self::Storage}}
fn hex(bytes:impl AsRef<[u8]>)->String{bytes.as_ref().iter().map(|b|format!("{b:02x}")).collect()}
pub fn partition(endpoint:&str,username:&str)->String{
    let mut sha=Sha256::new();sha.update(endpoint.as_bytes());sha.update(b"\0");sha.update(username.as_bytes());
    hex(sha.finalize())
}

#[derive(Default,Deserialize,Serialize)]
#[serde(default,rename_all="camelCase")]
pub struct Edit {
    vault_id:String,id:String,parent_id:String,name:String,content:String,expected_revision:i64,
    idempotency_key:String,
    #[serde(skip_serializing_if="not")] unique:bool,
}
fn not(b:&bool)->bool{!*b}
pub enum Action {
    Config,Vaults,Problems(String),Compare{vault:String,id:String},List{vault:String,parent:String,query:String,trash:bool},Read{vault:String,id:String},
    Create{input:Edit,directory:bool},Update(Edit),Stash(Edit),Move(Edit),
    Trash{vault:String,id:String,revision:i64,restore:bool},
}
pub struct ResultValue { pub data:Value,pub changed:bool }
fn unchanged(data:Value)->Result<ResultValue,Error>{Ok(ResultValue{data,changed:false})}
fn changed(data:Value)->Result<ResultValue,Error>{Ok(ResultValue{data,changed:true})}
fn text<'a>(obj:&'a Value,key:&str)->&'a str{obj[key].as_str().unwrap_or("")}
fn yes(obj:&Value,key:&str)->bool{obj[key].as_bool().unwrap_or(false)}
fn number(obj:&Value,key:&str)->i64{obj[key].as_i64().unwrap_or(0)}
fn string_patch(note:&mut Value,key:&str,s:String){
    if s.is_empty(){if let Some(map)=note.as_object_mut(){map.remove(key);}}
    else{note[key]=json!(s);}
}
struct Snapshot {config:Value,vaults:BTreeMap<String,Value>,entries:BTreeMap<String,Value>}
impl Snapshot {
    fn read(db:&Connection)->Result<Self,Error>{
        let mut snap=Self {config:json!({"enabled":true,"allowRead":true,"allowWrite":false}),
            vaults:BTreeMap::new(),entries:BTreeMap::new()};
        let mut query=db.prepare("SELECT kind,id,value FROM records WHERE kind IN ('config','vault','entry') ORDER BY kind,id")?;
        let mut rows=query.query([])?;
        let mut rows_count=0usize;
        let mut total=0usize;
        while let Some(row)=rows.next()?{
            let (kind,id,value):(String,String,String)=(row.get(0)?,row.get(1)?,row.get(2)?);
            rows_count+=1;
            total=total.checked_add(value.len()).ok_or(Error::Storage)?;
            if rows_count>MAX_RECORDS||total>MAX_TOTAL||id.len()>256||value.len()>16*MAX_TEXT{return Err(Error::Storage);}
            let parsed:Value=serde_json::from_str(&value)?;
            if !parsed.is_object(){return Err(Error::Storage);}
            match kind.as_str(){
                "config"=>snap.config=parsed,
                "vault" if text(&parsed,"id")==id=>{snap.vaults.insert(id,parsed);}
                "entry" if text(&parsed,"id")==id=>{snap.entries.insert(id,parsed);}
                _=>return Err(Error::Storage),
            }
        }
        Ok(snap)
    }
    fn entry(&self,vault:&str,id:&str)->Result<&Value,Error>{
        self.entries.get(id).filter(|e|text(e,"vaultId")==vault).ok_or(Error::NotFound)
    }
    fn ancestry<'a>(&'a self,vault:&str,mut parent:&'a str)->Result<Vec<&'a Value>,Error>{
        let mut seen=BTreeSet::new();
        let mut items=Vec::new();
        while !parent.is_empty(){
            if items.len()>=128||!seen.insert(parent){return Err(Error::Invalid);}
            let e=self.entry(vault,parent)?;
            items.push(e);parent=text(e,"parentId");
        }
        Ok(items)
    }
    fn removed(&self,entry:&Value)->bool {
        if yes(entry,"deleted")||text(entry,"name")==".czl-trash"{return true;}
        self.ancestry(text(entry,"vaultId"),text(entry,"parentId")).map_or(true,|e|
            e.into_iter().any(|e|yes(e,"deleted")||text(e,"name")==".czl-trash"))
    }
    fn trash_root(&self,entry:&Value)->bool {
        if !yes(entry,"deleted"){return false;}
        self.ancestry(text(entry,"vaultId"),text(entry,"parentId")).is_ok_and(|a|{
            for item in a{
                if text(item,"name")==".czl-trash"{return true;}
                if yes(item,"deleted"){return false;}
            }
            true
        })
    }
    fn path(&self,entry:&Value)->String{
        self.ancestry(text(entry,"vaultId"),text(entry,"parentId")).unwrap_or_default()
            .into_iter().take(65).rev().map(|e|text(e,"name")).collect::<Vec<_>>().join("/")
    }
    fn parent(&self,vault:&str,parent:&str,id:&str)->Result<(),Error>{
        let path=self.ancestry(vault,parent).map_err(|_|Error::Invalid)?;
        if path.len()>65||path.iter().any(|e|text(e,"id")==id||!yes(e,"directory")||
                yes(e,"deleted")||text(e,"name")==".czl-trash"){return Err(Error::Invalid);}
        Ok(())
    }
    fn unique(&self,vault:&str,parent:&str,name:&str,except:&str)->bool{
        let name=name.to_lowercase();
        !self.entries.values().any(|e|text(e,"vaultId")==vault&&text(e,"parentId")==parent&&
                text(e,"id")!=except&&text(e,"name").to_lowercase()==name&&!yes(e,"deleted"))
    }
    fn preserves_descendants(&self,note:&Value)->bool{
        if !yes(note,"directory"){return true;}
        let (id,vault)=(text(note,"id"),text(note,"vaultId"));
        !self.entries.values().any(|e|text(e,"vaultId")==vault&&(yes(e,"uncertain")||text(e,"status")=="conflict")&&
            self.ancestry(vault,text(e,"parentId")).is_ok_and(|chain|chain.into_iter().any(|p|text(p,"id")==id)))
    }
    fn problem<'a>(&self,e:&'a Value)->&'a str {
        if text(e,"remoteId").is_empty()&&!yes(e,"uncertain")&&self.removed(e){return "";}
        if text(e,"status")=="conflict"&&!self.removed(e){return "conflict";}
        let error=text(e,"syncError");
        if error=="temporary"&&number(e,"syncAttempts")<3 {return "";}
        error
    }
    fn problems(&self,vault:&str)->Result<Value,Error>{
        if !self.vaults.contains_key(vault){return Err(Error::NotFound);}
        let mut result=self.entries.values().filter_map(|e|{
            let problem=self.problem(e);
            if text(e,"vaultId")!=vault||problem.is_empty(){return None;}
            Some(json!({"id":text(e,"id"),"vaultId":vault,"name":text(e,"name"),"path":self.path(e),
                "kind":problem,"detail":text(e,"syncDetail"),"attempts":number(e,"syncAttempts"),
                "directory":yes(e,"directory"),"attachment":yes(e,"attachment"),"remoteOnly":false}))
        }).collect::<Vec<_>>();
        result.sort_by(|a,b|{
            let name=|obj:&Value| format!("{}/{}",text(obj,"path"),text(obj,"name")).to_lowercase();
            (text(a,"kind")=="temporary").cmp(&(text(b,"kind")=="temporary")).then_with(||name(a).cmp(&name(b)))
        });
        Ok(Value::Array(result))
    }
    fn lists(&self,vault:&str,parent:&str,query:&str,trash:bool)->Result<Value,Error>{
        if !self.vaults.contains_key(vault){return Err(Error::NotFound);}
        let term=query.trim().to_lowercase();
        let mut output=Vec::new();
        for e in self.entries.values().filter(|e|text(e,"vaultId")==vault&&text(e,"name")!=".czl-trash"){
            if (trash && !self.trash_root(e))||(!trash&&self.removed(e)){continue;}
            if term.is_empty()&&text(e,"parentId")!=parent&&!trash{continue;}
            if !term.is_empty()&&!format!("{}\n{}",text(e,"name"),text(e,"content")).to_lowercase().contains(&term){continue;}
            let mut row=e.clone();
            let map=row.as_object_mut().ok_or(Error::Storage)?;
            for key in ["content","remoteContent","path","snippet"] {map.remove(key);}
            if !term.is_empty(){string_patch(&mut row,"snippet",snippet(text(e,"content"),&term));}
            if !term.is_empty()||trash{string_patch(&mut row,"path",self.path(e));}
            output.push(row);
        }
        output.sort_by(|a,b| if !term.is_empty(){number(b,"modified").cmp(&number(a,"modified"))}else{
            yes(b,"directory").cmp(&yes(a,"directory")).then_with(||text(a,"name").to_lowercase().cmp(&text(b,"name").to_lowercase()))
        });
        Ok(Value::Array(output))
    }
}
fn valid_name(name:&str)->bool {
    if name.is_empty()||name.len()>240||name.trim()!=name||matches!(name,"."|"..")||name.ends_with('.')||
        name.chars().any(|ch|ch<' '||"/\\<>:\"|?*".contains(ch)){return false;}
    let stem=name.split('.').next().unwrap_or("").to_ascii_uppercase();
    !matches!(stem.as_str(),"CON"|"PRN"|"AUX"|"NUL")&&
        !((stem.starts_with("COM")||stem.starts_with("LPT"))&&stem.len()==4&&matches!(stem.as_bytes()[3],b'1'..=b'9'))
}
fn snippet(content:&str,key:&str)->String{
    let lower=content.to_lowercase();
    let Some(i)=lower.find(key).filter(|_|lower.len()==content.len()) else{return String::new();};
    if !content.is_char_boundary(i)||!content.is_char_boundary(i+key.len()){return String::new();}
    let start=content[..i].char_indices().rev().nth(39).map_or(0,|(n,_)|n);
    let end=i+key.len();
    let end=content[end..].char_indices().nth(80).map_or(content.len(),|(n,_)|end+n);
    let mut result=content[start..end].split_whitespace().collect::<Vec<_>>().join(" ");
    if start>0{result.insert(0,'…');}if end<content.len(){result.push('…');}result
}
fn checks(input:&Edit)->Result<(),Error>{
    if [&input.id,&input.vault_id,&input.parent_id,&input.idempotency_key].into_iter()
        .any(|s|s.len()>256||s.contains('\0'))||input.content.len()>MAX_TEXT{return Err(Error::Invalid);}
    Ok(())
}
fn clean(note:&mut Value){
    if let Some(map)=note.as_object_mut(){
        for k in ["syncError","syncDetail","syncAttempts","syncRetryAt","path","snippet"] {map.remove(k);}
    }
}
fn stamp(note:&mut Value,now:i64)->Result<(),Error>{
    note["modified"]=json!(now);
    if number(note,"revision")==0&&number(note,"created")==0{note["created"]=json!(now);}
    note["revision"]=json!(number(note,"revision").checked_add(1).ok_or(Error::Invalid)?);
    Ok(())
}
pub(crate) fn digest(value:&impl Serialize)->Result<String,Error>{
    // Go encoding/json in the old store escapes HTML-significant runes
    // and JS separators in strings before hashing the exact request.
    let go=serde_json::to_string(value)?.replace('<',"\\u003c").replace('>',"\\u003e")
        .replace('&',"\\u0026").replace('\u{2028}',"\\u2028").replace('\u{2029}',"\\u2029");
    Ok(hex(Sha256::digest(go.as_bytes())))
}
fn retry(db:&Connection,input:&Edit,hash:&str)->Result<Option<Value>,Error>{
    if input.idempotency_key.is_empty(){return Ok(None);}
    let record:Option<(String,String)>=db.query_row("SELECT digest,result FROM requests WHERE key=?1",
        [&input.idempotency_key],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
    let Some((known,row))=record else{return Ok(None);};
    if known!=hash{return Err(Error::Invalid);}
    let row:Value=serde_json::from_str(&row)?;
    if text(&row,"vaultId")!=input.vault_id{return Err(Error::NotFound);}
    Ok(Some(row))
}
fn persist(tx:&Transaction<'_>,note:&Value,key:&str,hash:&str)->Result<(),Error>{
    let encoded=serde_json::to_string(note)?;
    tx.execute("INSERT INTO records(kind,id,value) VALUES('entry',?1,?2)
        ON CONFLICT(kind,id) DO UPDATE SET value=excluded.value",params![text(note,"id"),encoded])?;
    if !key.is_empty(){tx.execute("INSERT INTO requests(key,digest,result) VALUES(?1,?2,?3)",params![key,hash,encoded])?;}
    Ok(())
}
fn write(
    tx:&Transaction<'_>,snap:&Snapshot,action:Action,now:i64
)->Result<ResultValue,Error>{
    if !yes(&snap.config,"enabled"){return Err(Error::Disabled);}
    match action {
        Action::Create{input,directory}=>{
            checks(&input)?;
            if !snap.vaults.contains_key(&input.vault_id){return Err(Error::NotFound);}
            #[derive(Serialize)]
            struct CreateDigest<'a>{#[serde(rename="Edit")] edit:&'a Edit,#[serde(rename="Directory")] directory:bool}
            let hash=digest(&CreateDigest{edit:&input,directory})?;
            if let Some(prior)=retry(tx,&input,&hash)?{return unchanged(prior);}
            let mut name=input.name.clone();
            if !directory&&!name.to_lowercase().ends_with(".md"){name.push_str(".md");}
            if !valid_name(&name){return Err(Error::Invalid);}
            snap.parent(&input.vault_id,&input.parent_id,"")?;
            if input.unique&&!snap.unique(&input.vault_id,&input.parent_id,&name,""){
                let (stem,ext)=if directory {(&name[..],"")}else{(&name[..name.len()-3],&name[name.len()-3..])};
                name=(2..1000).map(|n|format!("{stem} {n}{ext}")).find(|name|snap.unique(&input.vault_id,&input.parent_id,name,""))
                    .ok_or(Error::Invalid)?;
            }
            if !valid_name(&name)||!snap.unique(&input.vault_id,&input.parent_id,&name,""){return Err(Error::Invalid);}
            let mut random=[0;16];getrandom::fill(&mut random).map_err(|_|Error::Unavailable)?;
            let id=hex(random);
            if snap.entries.contains_key(&id){return Err(Error::Storage);}
            let mut entry=json!({"id":id,"vaultId":input.vault_id,"parentId":input.parent_id,"name":name,
                "directory":directory,"attachment":false,"type":"text/markdown","size":0,"revision":0,
                "status":"pending","remoteId":"","deleted":false,"uncertain":false});
            string_patch(&mut entry,"content",input.content);
            stamp(&mut entry,now)?;
            persist(tx,&entry,&input.idempotency_key,&hash)?;
            changed(entry)
        }
        Action::Update(input)=>{
            checks(&input)?;
            let mut entry=snap.entry(&input.vault_id,&input.id)?.clone();
            let hash=digest(&input)?;
            if let Some(prior)=retry(tx,&input,&hash)?{return unchanged(prior);}
            if number(&entry,"revision")!=input.expected_revision{return Err(Error::Revision);}
            if yes(&entry,"directory")||yes(&entry,"attachment")||snap.removed(&entry){return Err(Error::Invalid);}
            if text(&entry,"content")==input.content{return unchanged(entry);}
            string_patch(&mut entry,"content",input.content);
            if text(&entry,"status")!="conflict"{entry["status"]=json!("pending");}
            clean(&mut entry);stamp(&mut entry,now)?;
            persist(tx,&entry,&input.idempotency_key,&hash)?;
            changed(entry)
        }
        Action::Stash(input)=>{
            checks(&input)?;
            let mut entry=snap.entry(&input.vault_id,&input.id)?.clone();
            if yes(&entry,"directory")||yes(&entry,"attachment")||snap.removed(&entry){return Err(Error::Invalid);}
            let old=text(&entry,"content").to_owned();
            if old==input.content{return unchanged(entry);}
            match text(&entry,"status"){
                "synced" if entry["base"].is_object()=>{
                    entry["remote"]=entry["base"].clone();string_patch(&mut entry,"remoteContent",old);
                }
                "conflict"=>{},
                _=>return Err(Error::Revision),
            }
            entry["status"]=json!("conflict");
            string_patch(&mut entry,"content",input.content);
            clean(&mut entry);stamp(&mut entry,now)?;persist(tx,&entry,"","")?;changed(entry)
        }
        Action::Move(input)=>{
            checks(&input)?;
            let mut entry=snap.entry(&input.vault_id,&input.id)?.clone();
            let hash=digest(&input)?;
            if number(&entry,"revision")!=input.expected_revision{return Err(Error::Revision);}
            if snap.removed(&entry)||text(&entry,"status")=="conflict"||yes(&entry,"uncertain")||
                !snap.preserves_descendants(&entry){return Err(Error::Conflict);}
            if !valid_name(&input.name)||!snap.unique(&input.vault_id,&input.parent_id,&input.name,&input.id){return Err(Error::Invalid);}
            snap.parent(&input.vault_id,&input.parent_id,&input.id)?;
            entry["name"]=json!(input.name);entry["parentId"]=json!(input.parent_id);entry["status"]=json!("pending");
            clean(&mut entry);stamp(&mut entry,now)?;persist(tx,&entry,&input.idempotency_key,&hash)?;changed(entry)
        }
        Action::Trash{vault,id,revision,restore}=>{
            let mut entry=snap.entry(&vault,&id)?.clone();
            if number(&entry,"revision")!=revision{return Err(Error::Revision);}
            if text(&entry,"status")=="conflict"||yes(&entry,"uncertain"){return Err(Error::Conflict);}
            if restore==!yes(&entry,"deleted"){return unchanged(entry);}
            if restore{
                let parent=text(&entry,"originalParent").to_owned();
                snap.parent(&vault,&parent,&id)?;
                if !snap.unique(&vault,&parent,text(&entry,"name"),&id){return Err(Error::Invalid);}
                entry["parentId"]=json!(parent);entry["deleted"]=json!(false);
            }else{
                let parent=text(&entry,"parentId").to_owned();
                string_patch(&mut entry,"originalParent",parent);entry["deleted"]=json!(true);
            }
            entry["status"]=json!("pending");clean(&mut entry);stamp(&mut entry,now)?;
            persist(tx,&entry,"","")?;changed(entry)
        }
        _=>Err(Error::Invalid),
    }
}
pub fn dispatch(db:&mut Connection,action:Action,now:i64,owner:&AtomicBool)->Result<ResultValue,Error>{
    if !owner.load(Ordering::Acquire){return Err(Error::Unavailable);}
    let is_write=matches!(&action,Action::Create{..}|Action::Update(_)|Action::Stash(_)|Action::Move(_)|Action::Trash{..});
    if is_write{
        let tx=db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let snap=Snapshot::read(&tx)?;
        let result=write(&tx,&snap,action,now)?;
        if !owner.load(Ordering::Acquire){return Err(Error::Unavailable);}
        tx.commit()?;return Ok(result);
    }
    let snap=Snapshot::read(db)?;
    if matches!(&action,Action::Config){return unchanged(snap.config);}
    if !yes(&snap.config,"enabled"){return Err(Error::Disabled);}
    match action {
        Action::Vaults=>{
            let mut vaults=snap.vaults.values().cloned().collect::<Vec<_>>();
            for vault in &mut vaults {
                let id=text(vault,"id");
                let count=snap.entries.values().filter(|e|text(e,"vaultId")==id&&!snap.problem(e).is_empty()).count();
                vault["problems"]=json!(count);
            }
            vaults.sort_by(|a,b|text(a,"name").cmp(text(b,"name")));unchanged(Value::Array(vaults))
        }
        Action::Problems(vault)=>unchanged(snap.problems(&vault)?),
        Action::Compare{vault,id}=>{
            let note=snap.entry(&vault,&id)?;
            let synced=text(note,"status")=="synced";
            let remote=if synced{&note["base"]}else{&note["remote"]};
            let content=text(note,if synced{"content"}else{"remoteContent"});
            #[derive(Serialize)]
            #[serde(rename_all="camelCase")]
            struct GoNode<'a>{id:&'a str,parent_id:&'a str,name:&'a str,directory:bool,blob_id:&'a str,
                #[serde(rename="type")] ty:&'a str,size:i64,
                #[serde(skip_serializing_if="zero")] created:i64,
                #[serde(skip_serializing_if="zero")] modified:i64}
            fn zero(n:&i64)->bool{*n==0}
            let node=remote.is_object().then(||GoNode{id:text(remote,"id"),parent_id:text(remote,"parentId"),
                name:text(remote,"name"),directory:yes(remote,"directory"),blob_id:text(remote,"blobId"),
                ty:text(remote,"type"),size:number(remote,"size"),created:number(remote,"created"),modified:number(remote,"modified")});
            // Resolution remains blocked until a confirmed fresh provider
            // snapshot exists. Never turn cached data into a trusted remote.
            unchanged(json!({"local":note,"remote":remote,"remoteContent":content,"remoteVersion":digest(&node)?,"stale":true}))
        }
        Action::List{vault,parent,query,trash}=>unchanged(snap.lists(&vault,&parent,&query,trash)?),
        Action::Read{vault,id}=>{
            let existing=snap.entry(&vault,&id)?;
            let mut row=existing.clone();row["deleted"]=json!(snap.removed(existing));
            string_patch(&mut row,"path",snap.path(existing));unchanged(row)
        }
        _=>Err(Error::Invalid),
    }
}


pub(crate) struct RemoteRef {pub account:String,pub root:String,pub target:String,pub text:bool}
pub(crate) fn compare_route(
    db:&Connection,vault:&str,id:&str,
)->Result<Option<RemoteRef>,Error> {
    let snap=Snapshot::read(db)?;
    if !yes(&snap.config,"enabled"){return Err(Error::Disabled);}
    let row=snap.entry(vault,id)?;
    let library=snap.vaults.get(vault).ok_or(Error::NotFound)?;
    let remote=text(row,"remoteId");
    if remote.is_empty(){return Ok(None);}
    Ok(Some(RemoteRef{account:text(library,"accountId").to_owned(),root:text(library,"rootId").to_owned(),
        target:remote.to_owned(),text:!yes(row,"directory")&&!yes(row,"attachment")}))
}

// Separate durable write ledger, consumed only by the trusted Notes round
// owner. No renderer can set uncertain, intent, remoteId, or baseHash.
pub(crate) struct PendingText {
    pub vault:String,pub local_id:String,pub account:String,pub root:String,pub parent:String,
    pub target:Option<String>,pub name:String,pub revision:i64,pub content:String,pub base:Value,
}
pub(crate) fn pending_text(
    db:&Connection,vault:&str,id:&str,
)->Result<Option<PendingText>,Error>{
    let snap=Snapshot::read(db)?;
    if !yes(&snap.config,"enabled"){return Err(Error::Disabled);}
    let entry=snap.entry(vault,id)?;
    let library=snap.vaults.get(vault).ok_or(Error::NotFound)?;
    if text(entry,"status")!="pending"||yes(entry,"uncertain")||entry["intent"].is_object()||
        yes(entry,"directory")||yes(entry,"attachment")||snap.removed(entry)||
        !text(entry,"syncError").is_empty()&&text(entry,"syncError")!="temporary" {
        return Ok(None);
    }
    let root=text(library,"rootId");
    let parent_id=text(entry,"parentId");
    let parent=if parent_id.is_empty(){root}else{
        let parent=snap.entry(vault,parent_id)?;
        if !yes(parent,"directory")||text(parent,"remoteId").is_empty(){return Ok(None);}
        text(parent,"remoteId")
    };
    let body=text(entry,"content");
    if body.len()>MAX_TEXT{return Err(Error::Invalid);}
    let remote=text(entry,"remoteId");
    Ok(Some(PendingText{vault:vault.to_owned(),local_id:id.to_owned(),account:text(library,"accountId").to_owned(),
        root:root.to_owned(),parent:parent.to_owned(),target:(!remote.is_empty()).then(||remote.to_owned()),
        name:text(entry,"name").to_owned(),revision:number(entry,"revision"),content:body.to_owned(),base:entry["base"].clone()}))
}
pub(crate) fn mark_inflight(
    db:&mut Connection,note:&PendingText,blob:&str,owner:&AtomicBool,
)->Result<(),Error>{
    if !owner.load(Ordering::Acquire){return Err(Error::Unavailable);}
    let tx=db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let snap=Snapshot::read(&tx)?;
    let mut e=snap.entry(&note.vault,&note.local_id)?.clone();
    if number(&e,"revision")!=note.revision||text(&e,"status")!="pending"||e["intent"].is_object()||yes(&e,"uncertain"){
        return Err(Error::Revision);
    }
    e["intent"]=json!({"id":note.target.as_deref().unwrap_or(""),"parentId":note.parent,"name":note.name,
        "directory":false,"blobId":blob,"type":"text/markdown","size":note.content.len()});
    e["intentHash"]=json!(digest(&note.content)?);
    e["uncertain"]=json!(true);
    persist(&tx,&e,"","")?;
    if !owner.load(Ordering::Acquire){return Err(Error::Unavailable);}
    tx.commit()?;Ok(())
}
pub(crate) fn settle_text(
    db:&mut Connection,note:&PendingText,result:Option<&czlmail_core::notes_wire::Node>,known_refusal:bool,
    owner:&AtomicBool,
)->Result<(),Error>{
    if !owner.load(Ordering::Acquire){return Err(Error::Unavailable);}
    if result.is_none()&&!known_refusal{return Ok(());}
    let tx=db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let snap=Snapshot::read(&tx)?;
    let mut e=snap.entry(&note.vault,&note.local_id)?.clone();
    let digest=digest(&note.content)?;
    if number(&e,"revision")!=note.revision||text(&e,"intentHash")!=digest||!yes(&e,"uncertain"){
        return Err(Error::Revision);
    }
    if let Some(node)=result {
        if node.directory||node.parent_id!=note.parent||node.name!=note.name||
            note.target.as_deref().is_some_and(|id|id!=node.id) {
            return Err(Error::Conflict);
        }
        e["status"]=json!("synced");e["remoteId"]=json!(node.id);
        e["size"]=json!(node.size);e["base"]=json!(node);e["remote"]=json!(node);
        e["baseHash"]=json!(digest);clean(&mut e);
    }
    e["uncertain"]=json!(false);
    let map=e.as_object_mut().ok_or(Error::Storage)?;
    map.remove("intent");map.remove("intentHash");
    persist(&tx,&e,"","")?;
    if !owner.load(Ordering::Acquire){return Err(Error::Unavailable);}
    tx.commit()?;Ok(())
}


/// Fresh remote view comes only from the worker's verified account/vault
/// route. A stale renderer comparison cannot construct this input.
pub(crate) fn resolve(
    db:&mut Connection,request:Resolve,remote:Option<czlmail_core::notes_wire::Node>,
    remote_content:String,now:i64,owner:&AtomicBool,
)->Result<ResultValue,Error> {
    if !owner.load(Ordering::Acquire){return Err(Error::Unavailable);}
    if request.version!=digest(&remote)?{return Err(Error::Conflict);}
    if !matches!(request.strategy.as_str(),"remote"|"local"|"both"|"merged")||
        request.content.len()>MAX_TEXT||remote_content.len()>MAX_TEXT{return Err(Error::Invalid);}
    let tx=db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let snap=Snapshot::read(&tx)?;
    if !yes(&snap.config,"enabled"){return Err(Error::Disabled);}
    let mut local=snap.entry(&request.vault,&request.id)?.clone();
    if number(&local,"revision")!=request.revision{return Err(Error::Revision);}
    if yes(&local,"directory")||yes(&local,"attachment"){return Err(Error::Invalid);}
    let mut backup=local.clone();
    let mut random=[0;16];getrandom::fill(&mut random).map_err(|_|Error::Unavailable)?;
    let id=hex(random);
    let name=format!("recovery-{}-{}",&id[..8],text(&local,"name"));
    if !valid_name(&name)||snap.entries.contains_key(&id)||!snap.unique(&request.vault,text(&local,"parentId"),&name,"") {
        return Err(Error::Invalid);
    }
    backup["id"]=json!(id);backup["name"]=json!(name);backup["remoteId"]=json!("");
    backup["uncertain"]=json!(false);backup["status"]=json!("pending");backup["deleted"]=json!(false);
    for field in ["base","baseHash","intent","remote"]{
        backup.as_object_mut().ok_or(Error::Invalid)?.remove(field);
    }
    stamp(&mut backup,now)?;
    persist(&tx,&backup,"","")?;
    local["baseHash"]=json!(digest(&remote_content)?);
    local.as_object_mut().ok_or(Error::Invalid)?.remove("intent");
    if matches!(request.strategy.as_str(),"remote"|"both"){
        if let Some(node)=remote {
            local["name"]=json!(node.name);
            local["status"]=json!("synced");
            local["base"]=json!(&node);
            local["remote"]=json!(node);
            string_patch(&mut local,"content",remote_content);
            string_patch(&mut local,"remoteContent",String::new());
        }else{
            local["deleted"]=json!(true);local["status"]=json!("remote_deleted");
        }
    }else{
        if remote.is_none(){local["remoteId"]=json!("");}
        local["remote"]=json!(&remote);local["base"]=json!(remote);local["status"]=json!("pending");
        if request.strategy=="merged"{string_patch(&mut local,"content",request.content);}
    }
    local["uncertain"]=json!(false);
    stamp(&mut local,now)?;
    persist(&tx,&local,"","")?;
    if !owner.load(Ordering::Acquire){return Err(Error::Unavailable);}
    tx.commit()?;changed(local)
}
pub(crate) struct Resolve {
    pub vault:String,pub id:String,pub revision:i64,pub version:String,pub strategy:String,pub content:String
}

pub(crate) struct PullVault {pub account:String,pub root:String,known:BTreeMap<String,Value>}
pub(crate) fn pull_vault(db:&Connection,vault:&str)->Result<PullVault,Error>{
    let snap=Snapshot::read(db)?;
    if !yes(&snap.config,"enabled"){return Err(Error::Disabled);}
    let library=snap.vaults.get(vault).ok_or(Error::NotFound)?;
    let mut known=BTreeMap::new();
    for e in snap.entries.values().filter(|e|text(e,"vaultId")==vault&&!text(e,"remoteId").is_empty()){
        let id=text(e,"remoteId");
        if known.insert(id.to_owned(),e.clone()).is_some(){return Err(Error::Storage);}
    }
    Ok(PullVault{account:text(library,"accountId").to_owned(),root:text(library,"rootId").to_owned(),known})
}
fn node_matches(stored:&Value,node:&czlmail_core::notes_wire::Node)->bool{
    stored.is_object()&&text(stored,"id")==node.id&&text(stored,"name")==node.name&&
        text(stored,"parentId")==node.parent_id&&yes(stored,"directory")==node.directory&&
        text(stored,"blobId")==node.blob_id&&number(stored,"size")==node.size
}
fn note_text(node:&czlmail_core::notes_wire::Node)->bool{
    !node.directory&&node.name.to_lowercase().ends_with(".md")
}
impl PullVault {
    pub(crate) fn need_text<'a>(&self,view:&'a czlmail_core::notes_wire::View)
        ->Vec<&'a czlmail_core::notes_wire::Node>{
        view.nodes().filter(|node|node.id!=self.root&&note_text(node)&&view.scoped(&self.root,&node.id).is_ok()&&
            self.known.get(&node.id).is_none_or(|e|!node_matches(&e["base"],node)&&!node_matches(&e["remote"],node)))
            .collect()
    }
}
fn under_trash(view:&czlmail_core::notes_wire::View,root:&str,id:&str)->bool{
    let mut next=id;
    for _ in 0..128{
        let Some(node)=view.node(next) else{return false;};
        if node.id==root{return false;}
        if node.name==".czl-trash"{return true;}
        next=&node.parent_id;
    }
    false
}
fn node_depth(view:&czlmail_core::notes_wire::View,root:&str,id:&str)->Option<usize>{
    let mut node=view.node(id)?;
    for n in 0..128{
        if node.id==root{return Some(n);}
        node=view.node(&node.parent_id)?;
    }
    None
}
fn make_note_id()->Result<String,Error>{
    let mut bytes=[0;16];getrandom::fill(&mut bytes).map_err(|_|Error::Unavailable)?;Ok(hex(bytes))
}
fn name_collision(
    snap:&Snapshot,vault:&str,parent:&str,node:&czlmail_core::notes_wire::Node,
)->Option<Value>{
    let term=node.name.to_lowercase();
    snap.entries.values().find(|e|text(e,"vaultId")==vault&&text(e,"parentId")==parent&&
        text(e,"name").to_lowercase()==term&&text(e,"remoteId").is_empty()&&
        (!snap.removed(e)||yes(e,"uncertain"))).cloned()
}
fn natural_text(
    current:Option<&Value>,node:&czlmail_core::notes_wire::Node,bodies:&BTreeMap<String,String>,
)->Option<String>{
    if !note_text(node){return Some(String::new());}
    if let Some(body)=bodies.get(&node.id){return Some(body.clone());}
    if let Some(row)=current {
        if node_matches(&row["remote"],node)&&text(row,"status")=="conflict" {
            return Some(text(row,"remoteContent").to_owned());
        }
        if node_matches(&row["base"],node)&&text(row,"status")=="synced" {
            return Some(text(row,"content").to_owned());
        }
    }
    None
}
pub(crate) fn apply_pull(
    db:&mut Connection,vault:&str,view:&czlmail_core::notes_wire::View,bodies:BTreeMap<String,String>,
    now:i64,owner:&AtomicBool,
)->Result<usize,Error>{
    if !owner.load(Ordering::Acquire){return Err(Error::Unavailable);}
    let tx=db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut snap=Snapshot::read(&tx)?;
    if !yes(&snap.config,"enabled"){return Err(Error::Disabled);}
    let library=snap.vaults.get(vault).ok_or(Error::NotFound)?;
    let root=text(library,"rootId").to_owned();
    if text(library,"accountId")!=view.local()||view.scoped(&root,&root).is_err(){return Err(Error::Conflict);}
    let mut ids=BTreeMap::<String,String>::new();
    for e in snap.entries.values().filter(|e|text(e,"vaultId")==vault&&!text(e,"remoteId").is_empty()){
        if ids.insert(text(e,"remoteId").to_owned(),text(e,"id").to_owned()).is_some(){return Err(Error::Storage);}
    }
    let mut nodes=view.nodes().filter(|n|n.id!=root&&view.scoped(&root,&n.id).is_ok())
        .filter_map(|n|node_depth(view,&root,&n.id).map(|depth|(depth,n))).collect::<Vec<_>>();
    nodes.sort_by(|(a,n),(b,m)|a.cmp(b).then_with(||n.id.cmp(&m.id)));
    let mut changes=0usize;
    for (_,node) in nodes {
        let parent=if node.parent_id==root{String::new()}else{
            let Some(parent)=ids.get(&node.parent_id) else{continue;};
            parent.to_owned()
        };
        let trashed=under_trash(view,&root,&node.id);
        let existing=ids.get(&node.id).and_then(|id|snap.entries.get(id)).cloned();
        if let Some(mut e)=existing.clone(){
            if (yes(&e,"deleted")==trashed||text(&e,"status")=="pending")&&
                (node_matches(&e["base"],node)||text(&e,"status")=="conflict"&&node_matches(&e["remote"],node)){
                if number(&e,"created")==0&&node.created>0{
                    e["created"]=json!(node.created);
                    persist(&tx,&e,"","")?;snap.entries.insert(text(&e,"id").to_owned(),e);changes+=1;
                }
                continue;
            }
        }
        let Some(body)=natural_text(existing.as_ref(),node,&bodies) else{continue;};
        if body.len()>MAX_TEXT{return Err(Error::Invalid);}
        let collision=existing.is_none().then(||name_collision(&snap,vault,&parent,node)).flatten();
        let local=match (existing,collision) {
            (Some(previous),_)=>Some(previous),
            (None,Some(candidate)) if yes(&candidate,"directory")==node.directory&&
                (node.directory||note_text(node)&&!yes(&candidate,"attachment")||yes(&candidate,"uncertain")&&
                    yes(&candidate,"attachment")&&number(&candidate,"size")==node.size)=>Some(candidate),
            (None,_)=>None,
        };
        let fresh=local.is_none();
        let mut e=match local{
            Some(value)=>value,
            None=>json!({"id":make_note_id()?,"vaultId":vault,"status":"synced","deleted":false,"uncertain":false,"revision":0}),
        };
        let id=text(&e,"id").to_owned();
        if fresh&&snap.entries.contains_key(&id){return Err(Error::Storage);}
        let hash=digest(&body)?;
        let target=serde_json::to_value(node)?;
        let pending=text(&e,"status")=="pending";
        let old_remote=text(&e,"remoteId").to_owned();
        e["remoteId"]=json!(node.id);
        if pending&&e["intent"].is_object()&&text(&e["intent"],"name")==node.name&&text(&e["intent"],"parentId")==node.parent_id&&
            yes(&e["intent"],"directory")==node.directory&&(!note_text(node)||text(&e,"intentHash")==hash){
            e["base"]=target.clone();e["remote"]=target;
            e["uncertain"]=json!(false);
            e["baseHash"]=json!(hash);
            let map=e.as_object_mut().ok_or(Error::Storage)?;
            map.remove("intent");map.remove("intentHash");
            if yes(&e,"deleted")==trashed&&(trashed||text(&e,"parentId")==parent)&&text(&e,"content")==body{
                e["status"]=json!("synced");e["size"]=json!(node.size);clean(&mut e);
            }
        } else if pending&&note_text(node)&&!text(&e,"baseHash").is_empty()&&text(&e,"baseHash")==hash&&
            text(&e["base"],"name")==node.name&&text(&e["base"],"parentId")==node.parent_id&&yes(&e,"deleted")==trashed {
            e["base"]=target.clone();e["remote"]=target;
        } else {
            let is_local_collision=old_remote.is_empty()&&!fresh;
            let keep_edited=!fresh&&text(&e,"status")!="synced"&&
                !(note_text(node)&&text(&e,"content")==body&&text(&e,"parentId")==parent&&text(&e,"name")==node.name&&yes(&e,"deleted")==trashed)&&
                !(is_local_collision&&(node.directory||yes(&e,"generated")&&number(&e,"revision")==1));
            if keep_edited{
                e["remote"]=target;string_patch(&mut e,"remoteContent",body);e["status"]=json!("conflict");
                clean(&mut e);stamp(&mut e,now)?;
            }else{
                if trashed&&!yes(&e,"deleted"){
                    let prior=text(&e,"parentId").to_owned();string_patch(&mut e,"originalParent",prior);
                }
                if !trashed||text(&e,"name").is_empty(){e["name"]=json!(node.name);}
                if text(&e["base"],"blobId")!=node.blob_id&&yes(&e,"attachment"){
                    e.as_object_mut().ok_or(Error::Storage)?.remove("blobKey");
                }
                e["parentId"]=json!(parent);e["directory"]=json!(node.directory);
                e["attachment"]=json!(!node.directory&&!note_text(node));e["type"]=json!(node.media_type);
                e["size"]=json!(node.size);e["deleted"]=json!(trashed);
                e["base"]=target.clone();e["remote"]=target;e["status"]=json!("synced");
                if note_text(node){e["baseHash"]=json!(hash);}
                string_patch(&mut e,"content",body);string_patch(&mut e,"remoteContent",String::new());
                clean(&mut e);
                if number(&e,"created")==0&&node.created>0{e["created"]=json!(node.created);}
                stamp(&mut e,now)?;
                if node.modified>0{e["modified"]=json!(node.modified);}
            }
        }
        // On an incompatible local name collision keep both files visible
        // and reserve the authenticated server row's name; never overwrite
        // the still independent local draft.
        if fresh{
            if let Some(mut other)=name_collision(&snap,vault,&parent,node){
                let old=text(&other,"id").to_owned();
                let original=text(&other,"name");
                let (stem,ext)=if yes(&other,"directory"){(original,"")}else{
                    original.rfind('.').map(|i|(&original[..i],&original[i..])).unwrap_or((original,""))
                };
                let aside=(2..1000).map(|n|format!("{stem} {n}{ext}")).find(|name|
                    valid_name(name)&&snap.unique(vault,&parent,name,&old)).ok_or(Error::Conflict)?;
                other["name"]=json!(aside);stamp(&mut other,now)?;
                persist(&tx,&other,"","")?;snap.entries.insert(old,other);
            }
        }
        persist(&tx,&e,"","")?;
        ids.insert(node.id.clone(),id.clone());snap.entries.insert(id,e);changes+=1;
    }
    // A node outside the vault but still in the account is not a provider
    // delete. Likewise an unresolved intent is retained for reconciliation.
    for e in snap.entries.values(){
        let id=text(e,"remoteId");
        if text(e,"vaultId")!=vault||id.is_empty()||view.node(id).is_some()||
            text(e,"status")=="remote_deleted"||yes(e,"uncertain"){continue;}
        let mut e=e.clone();
        e.as_object_mut().ok_or(Error::Storage)?.remove("remote");
        if text(&e,"status")=="synced"{e["deleted"]=json!(true);e["status"]=json!("remote_deleted");}
        else{e["status"]=json!("conflict");}
        clean(&mut e);stamp(&mut e,now)?;
        persist(&tx,&e,"","")?;changes+=1;
    }
    if !owner.load(Ordering::Acquire){return Err(Error::Unavailable);}
    tx.commit()?;Ok(changes)
}


pub(crate) fn bind_root(
    db:&mut Connection,account:&str,root:&czlmail_core::notes_wire::Node,
    owner:&AtomicBool,
)->Result<ResultValue,Error>{
    if !owner.load(Ordering::Acquire)||!root.directory||root.name!="Notes"||!root.parent_id.is_empty(){
        return Err(Error::Invalid);
    }
    let tx=db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let snap=Snapshot::read(&tx)?;
    if !yes(&snap.config,"enabled"){return Err(Error::Disabled);}
    if let Some(v)=snap.vaults.values().find(|v|text(v,"accountId")==account){
        return if text(v,"rootId")==root.id{unchanged(v.clone())}else{Err(Error::Invalid)};
    }
    let id=make_note_id()?;
    if snap.vaults.contains_key(&id){return Err(Error::Storage);}
    let row=json!({"id":id,"accountId":account,"rootId":root.id,"name":root.name,"error":"","syncedAt":0,"problems":0});
    tx.execute("INSERT INTO records(kind,id,value) VALUES('vault',?1,?2)",params![id,serde_json::to_string(&row)?])?;
    if !owner.load(Ordering::Acquire){return Err(Error::Unavailable);}
    tx.commit()?;changed(row)
}
