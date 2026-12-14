//! Legacy cache projections for the actual calendars/contacts/files pages.
//! Query identifiers come only from constant enum variants; argument values
//! remain bound, and this module never dispatches unauthenticated provider IO.
use crate::native_calendar_clock::{is_task,occurrences};
use rusqlite::{Connection,OptionalExtension,params,params_from_iter,types::Value as Sql};
use serde_json::{Value,json};
use std::sync::{Arc,atomic::{AtomicBool,Ordering}};

const MAX_CONTACTS:i64=5000;
const MAX_FILES:i64=20_000;
pub enum Read {
    Calendars,
    AddressBooks,
    Contacts {account:String,book:String,query:String},
    Contact{account:String,id:String},
    Event{account:String,id:String},
    Events {from:i64,to:i64},
    Tasks,
    Files{account:String,parent:String},
    File{account:String,id:String},
    FindFiles{account:String,query:String},
    Path{account:String,node:String}, Favorites,
}
pub fn project(db:&Connection,query:Read)->rusqlite::Result<Value> {
    match query {
        Read::Calendars=>calendars(db),
        Read::AddressBooks=>books(db),
        Read::Contacts{account,book,query}=>contacts(db,&account,&book,&query),
        Read::Contact{account,id}=>crate::native_pim_forms::contact(db,&account,&id),
        Read::Event{account,id}=>crate::native_pim_forms::event(db,&account,&id,&Default::default()),
        Read::Events{from,to}=>events(db,from,to),
        Read::Tasks=>tasks(db),
        Read::Files{account,parent}=>files(db,&account,&parent,None,None),
        Read::File{account,id}=>files(db,&account,"",Some(&id),None),
        Read::FindFiles{account,query}=>files(db,&account,"",None,Some(&query)),
        Read::Path{account,node}=>path(db,&account,&node),
        Read::Favorites=>favorites(db),
    }
}
fn as_null_if_empty(rows:Vec<Value>)->Value {if rows.is_empty(){Value::Null}else{Value::Array(rows)}}
fn parse(s:String)->Value {serde_json::from_str(&s).unwrap_or(Value::Null)}
fn decode_column(row:&rusqlite::Row<'_>,at:usize)->rusqlite::Result<Value> {
    row.get::<_,String>(at).map(parse)
}
fn calendars(db:&Connection)->rusqlite::Result<Value> {
    let mut stmt=db.prepare_cached("SELECT c.account_id,c.id,c.name,c.description,c.color,c.sort_order,
        c.is_visible,c.is_subscribed,c.is_default,c.my_rights FROM calendars c
        LEFT JOIN accounts a ON a.id=c.account_id
        ORDER BY COALESCE(a.is_personal,0) DESC,c.account_id,c.is_default DESC,c.sort_order,c.name")?;
    let rows=stmt.query_map([],|r| Ok(json!({"accountId":r.get::<_,String>(0)?,"id":r.get::<_,String>(1)?,
        "name":r.get::<_,String>(2)?,"description":r.get::<_,String>(3)?,"color":r.get::<_,String>(4)?,
        "sortOrder":r.get::<_,i64>(5)?,"isVisible":r.get::<_,bool>(6)?,"isSubscribed":r.get::<_,bool>(7)?,
        "isDefault":r.get::<_,bool>(8)?,"myRights":decode_column(r,9)?})))?.collect::<Result<Vec<_>,_>>()?;
    Ok(as_null_if_empty(rows))
}
fn books(db:&Connection)->rusqlite::Result<Value> {
    let mut stmt=db.prepare_cached("SELECT b.account_id,b.id,b.name,b.description,b.sort_order,b.is_subscribed,
        b.is_default,b.my_rights FROM address_books b LEFT JOIN accounts a ON a.id=b.account_id
        ORDER BY COALESCE(a.is_personal,0) DESC,b.account_id,b.is_default DESC,b.sort_order,b.name")?;
    let rows=stmt.query_map([],|r| Ok(json!({"accountId":r.get::<_,String>(0)?,"id":r.get::<_,String>(1)?,
        "name":r.get::<_,String>(2)?,"description":r.get::<_,String>(3)?,"sortOrder":r.get::<_,i64>(4)?,
        "isSubscribed":r.get::<_,bool>(5)?,"isDefault":r.get::<_,bool>(6)?,"myRights":decode_column(r,7)?})))?
        .collect::<Result<Vec<_>,_>>()?;
    Ok(as_null_if_empty(rows))
}
fn contacts(db:&Connection,account:&str,book:&str,query:&str)->rusqlite::Result<Value> {
    let mut text=String::from("SELECT account_id,id,address_book_ids,display_name,organization,emails_json,
        phones_json,kind,keywords_json,has_photo FROM contacts c WHERE 1=1");
    let mut values=Vec::<Sql>::new();
    if !account.is_empty(){text.push_str(" AND account_id=?");values.push(account.to_owned().into());}
    if !book.is_empty(){text.push_str(" AND EXISTS(SELECT 1 FROM json_each(c.address_book_ids) WHERE value=?)");
        values.push(book.to_owned().into());}
    if !query.trim().is_empty(){text.push_str(" AND search_text LIKE ? ESCAPE '\\'");
        values.push(like(query.trim()).into());}
    text.push_str(" ORDER BY sort_name LIMIT ?");
    values.push(MAX_CONTACTS.into());
    let mut stmt=db.prepare_cached(&text)?;
    let rows=stmt.query_map(params_from_iter(values),|r| Ok(json!({
        "accountId":r.get::<_,String>(0)?,"id":r.get::<_,String>(1)?,"addressBookIds":decode_column(r,2)?,
        "displayName":r.get::<_,String>(3)?,"organization":r.get::<_,String>(4)?,"emails":decode_column(r,5)?,
        "phones":decode_column(r,6)?,"kind":r.get::<_,String>(7)?,"keywords":decode_column(r,8)?,"hasPhoto":r.get::<_,bool>(9)?
    })))?.collect::<Result<Vec<_>,_>>()?;
    Ok(as_null_if_empty(rows))
}
fn like(query:&str)->String {
    let mut out=String::from("%");
    for ch in query.to_lowercase().chars().take(512){
        if matches!(ch,'%'|'_'|'\\'){out.push('\\');}
        out.push(ch);
    }
    out.push('%');out
}
fn events(db:&Connection,from:i64,to:i64)->rusqlite::Result<Value> {
    if to<=from||to.saturating_sub(from)>400*86400 {return Err(rusqlite::Error::InvalidQuery);}
    let mut stmt=db.prepare_cached("SELECT account_id,raw_json FROM calendar_events WHERE
        start_at < ?2 AND (end_at IS NULL OR end_at >= ?1 OR is_recurring=1)")?;
    let mut rows=stmt.query(params![from,to])?;
    let mut found=vec![];
    let mut scanned=0usize;
    while let Some(r)=rows.next()? {
        scanned+=1;
        if scanned>20_000 {return Err(rusqlite::Error::InvalidQuery);}
        let account:String=r.get(0)?;
        let data=decode_column(r,1)?;
        found.extend(occurrences(&account,&data,from,to));
        if found.len()>50_000 {return Err(rusqlite::Error::InvalidQuery);}
    }
    found.sort_by_key(|(when,_)|*when);
    Ok(as_null_if_empty(found.into_iter().map(|(_,value)|value).collect()))
}
fn tasks(db:&Connection)->rusqlite::Result<Value> {
    let mut stmt=db.prepare_cached("SELECT account_id,raw_json FROM calendar_events
        WHERE raw_json LIKE '%\"due\"%' OR raw_json LIKE '%\"progress\"%' OR raw_json LIKE '%\"Task\"%'")?;
    let mut rows=stmt.query([])?;
    let mut tasks=vec![];
    let now=chrono::Utc::now();
    while let Some(row)=rows.next()? {
        let task=decode_column(row,1)?;
        if is_task(&task) {
            let account=row.get::<_,String>(0)?;
            tasks.push(crate::native_calendar_clock::task_item(&account,&task,now));
            if tasks.len()>MAX_CONTACTS as usize {return Err(rusqlite::Error::InvalidQuery);}
        }
    }
    tasks.sort_by(|a,b|{
        let a_due=a["due"].as_str().unwrap_or("");
        let b_due=b["due"].as_str().unwrap_or("");
        a["completed"].as_bool().cmp(&b["completed"].as_bool())
            .then_with(||a_due.is_empty().cmp(&b_due.is_empty())).then_with(||a_due.cmp(b_due))
    });
    Ok(as_null_if_empty(tasks))
}
fn files(db:&Connection,account:&str,parent:&str,id:Option<&str>,keyword:Option<&str>)->rusqlite::Result<Value> {
    let mut query=String::from("SELECT account_id,id,COALESCE(parent_id,''),name,type,blob_id,size,created_at,
        modified_at,content_type,role,my_rights FROM file_nodes WHERE account_id=?1");
    let mut values=vec![Sql::Text(account.to_owned())];
    if let Some(id)=id {query.push_str(" AND id=?");values.push(id.to_owned().into());}
    else if let Some(keyword)=keyword {query.push_str(" AND lower(name) LIKE ? ESCAPE '\\'");
        values.push(like(keyword.trim()).into());}
    else if parent.is_empty() {query.push_str(" AND parent_id IS NULL");}
    else {query.push_str(" AND parent_id=?");values.push(parent.to_owned().into());}
    query.push_str(" ORDER BY type='file',name COLLATE NOCASE LIMIT ?");
    values.push(MAX_FILES.into());
    let map=|r:&rusqlite::Row<'_>| Ok(json!({"accountId":r.get::<_,String>(0)?,"id":r.get::<_,String>(1)?,
        "parentId":r.get::<_,String>(2)?,"name":r.get::<_,String>(3)?,"isDirectory":r.get::<_,String>(4)?=="directory",
        "blobId":r.get::<_,String>(5)?,"size":r.get::<_,i64>(6)?,"created":r.get::<_,i64>(7)?,"modified":r.get::<_,i64>(8)?,
        "contentType":r.get::<_,String>(9)?,"role":r.get::<_,String>(10)?,"myRights":decode_column(r,11)?}));
    let mut stmt=db.prepare_cached(&query)?;
    if id.is_some() {
        return stmt.query_row(params_from_iter(values),map).optional().map(|row|row.unwrap_or(Value::Null));
    }
    let rows=stmt.query_map(params_from_iter(values),map)?.collect::<Result<Vec<_>,_>>()?;
    Ok(as_null_if_empty(rows))
}

fn path(db:&Connection,account:&str,id:&str)->rusqlite::Result<Value> {
    let mut current=id.to_owned();
    let mut ancestors=Vec::new();
    let mut seen=std::collections::BTreeSet::new();
    while !current.is_empty() && ancestors.len()<64 && seen.insert(current.clone()) {
        let found=files(db,account,"",Some(&current),None)?;
        if found.is_null(){break;}
        current=found["parentId"].as_str().unwrap_or("").to_owned();
        ancestors.push(found);
    }
    ancestors.reverse();
    Ok(as_null_if_empty(ancestors))
}

fn favorite_keys(db:&Connection)->rusqlite::Result<Vec<String>> {
    let value:Option<String>=db.query_row("SELECT value FROM app_settings WHERE key='fileFavorites'",
        [],|row|row.get(0)).optional()?;
    let list=value.and_then(|json|serde_json::from_str::<Option<Vec<String>>>(&json).ok().flatten()).unwrap_or_default();
    if list.len()>20_000{return Err(rusqlite::Error::InvalidQuery);}
    Ok(list)
}
fn favorites(db:&Connection)->rusqlite::Result<Value> {
    let mut out=Vec::new();
    for k in favorite_keys(db)? {
        let Some((account,id))=k.split_once('/') else{continue;};
        let found=files(db,account,"",Some(id),None)?;
        if !found.is_null(){out.push(found);}
    }
    Ok(as_null_if_empty(out))
}
pub fn set_favorite(db:&mut Connection,account:&str,id:&str,flag:bool,time:i64,owner:Arc<AtomicBool>)->rusqlite::Result<()> {
    if account.is_empty()||account.contains('/')||!czlmail_core::mail_store::jmap_id(id)||
        !owner.load(Ordering::Acquire){return Err(rusqlite::Error::InvalidQuery);}
    let tx=db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let key=format!("{account}/{id}");
    let mut keys=favorite_keys(&tx)?;
    keys.retain(|prior|prior!=&key);
    if flag {
        if files(&tx,account,"",Some(id),None)?.is_null(){return Err(rusqlite::Error::QueryReturnedNoRows);}
        keys.push(key);
    }
    let value=if keys.is_empty(){Value::Null.to_string()}else{json!(keys).to_string()};
    tx.execute("INSERT INTO app_settings(key,value,updated_at) VALUES('fileFavorites',?1,?2)
        ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",params![value,time])?;
    if !owner.load(Ordering::Acquire){return Err(rusqlite::Error::InvalidQuery);}
    tx.commit()
}
