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
fn digest(value:&impl Serialize)->Result<String,Error>{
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

