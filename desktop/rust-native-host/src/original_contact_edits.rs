//! Original JSContact editor write shapes; preserve untouched nested
//! server fields by retaining stable original entry keys and values.
use super::original_pim_edits::{Error,Planned,create,update};
use czlmail_core::{mail_store::jmap_id,pim_store::Kind};
use rusqlite::{Connection,params};
use serde_json::{Value,Map,json};
use std::collections::BTreeSet;

fn s<'a>(data:&'a Value,field:&str)->&'a str{data[field].as_str().unwrap_or("")}
fn t<'a>(data:&'a Value,field:&str)->&'a str{s(data,field).trim()}
fn items<'a>(data:&'a Value,k:&str)->impl Iterator<Item=&'a Value>{data[k].as_array().into_iter().flatten()}
fn map_or_null(map:Map<String,Value>)->Value{if map.is_empty(){Value::Null}else{Value::Object(map)}}
fn opt(s:&str)->Value{if s.is_empty(){Value::Null}else{json!(s)}}
fn context(s:&str)->Value{if s.is_empty(){Value::Null}else{json!({(s):true})}}
fn one(key:&str,v:Value)->Value{if v.is_null(){Value::Null}else{json!({(key):v})}}
fn original_row<'a>(view:&'a Value,kind:&str,key:&str,link:Option<bool>)->Option<&'a Value>{
    if key.is_empty(){return None;}
    items(view,kind).find(|v|s(v,"key")==key&&link.is_none_or(|l| l==v["link"].as_bool().unwrap_or(false)))
}
fn entry(
    old:&Value,result:&Map<String,Value>,kind:&str,key:&str,prefix:&str,idx:usize
)->Result<(String,Map<String,Value>,bool),Error>{
    let src=old[kind].as_object();
    if !key.is_empty()&&key.len()<=128&&
        let Some(data)=src.and_then(|x|x.get(key)).and_then(Value::as_object) {
        if result.contains_key(key){return Err(Error::Shape);}
        return Ok((key.to_owned(),data.clone(),false));
    }
    for n in idx..idx+1024{
        let key=format!("{prefix}{n}");
        if !result.contains_key(&key)&&!src.is_some_and(|x|x.contains_key(&key)){
            return Ok((key,Map::new(),true));
        }
    }
    Err(Error::Shape)
}
fn retain_unexposed(
    result:&mut Map<String,Value>,original:&Value,view:&Value,field:&str,visible:&str,link:Option<bool>,
){
    for (key,value) in original[field].as_object().into_iter().flatten(){
        if original_row(view,visible,key,link).is_none(){
            result.entry(key.clone()).or_insert_with(||value.clone());
        }
    }
}
fn put(row:&mut Map<String,Value>,fresh:bool,dirty:bool,key:&str,value:Value){
    if !fresh&&!dirty{return;}
    if value.is_null(){row.remove(key);}else{row.insert(key.to_owned(),value);}
}
fn uuid()->Result<String,Error>{
    let mut bytes=[0u8;16];
    getrandom::fill(&mut bytes).map_err(|_|Error::Cache)?;
    bytes[6]=(bytes[6]&0x0f)|0x40;bytes[8]=(bytes[8]&0x3f)|0x80;
    let hex=bytes.into_iter().map(|b|format!("{b:02x}")).collect::<String>();
    Ok(format!("urn:uuid:{}-{}-{}-{}-{}",&hex[..8],&hex[8..12],&hex[12..16],&hex[16..20],&hex[20..]))
}
fn photo(data:&str)->Result<Value,Error>{
    if data.is_empty(){return Ok(Value::Null);}
    let (mime,body)=data.strip_prefix("data:").and_then(|d|d.split_once(";base64,")).ok_or(Error::Shape)?;
    if !matches!(mime,"image/jpeg"|"image/png"|"image/gif"|"image/webp"|"image/bmp"|"image/avif"|"image/heic")||
        body.is_empty()||body.len()>(2<<20)||!body.bytes().all(|b|b.is_ascii_alphanumeric()||b"+/=".contains(&b)){
        return Err(Error::Shape);
    }
    Ok(json!({"kind":"photo","uri":data,"mediaType":mime}))
}
fn same(input:&Value,view:&Value,fields:&[&str])->bool{
    view.is_object()&&fields.iter().all(|field|t(input,field)==t(view,field))
}
fn as_json_date(value:&str)->Result<Value,Error>{
    if value.starts_with("--")&&value.len()==7{
        let joined=format!("2000-{}",&value[2..]);
        let date=chrono::NaiveDate::parse_from_str(&joined,"%Y-%m-%d").map_err(|_|Error::Shape)?;
        use chrono::Datelike;
        Ok(json!({"@type":"PartialDate","month":date.month(),"day":date.day()}))
    }else{
        let date=chrono::NaiveDate::parse_from_str(value,"%Y-%m-%d").map_err(|_|Error::Shape)?;
        use chrono::Datelike;
        Ok(json!({"@type":"PartialDate","year":date.year(),"month":date.month(),"day":date.day()}))
    }
}
pub fn save(db:&Connection,account:&str,input:Value)->Result<Planned,Error>{
    if s(&input,"accountId")!=account||!input.is_object(){return Err(Error::Shape);}
    for field in ["emails","phones","addresses","onlineServices","anniversaries","personalInfo","keywords","memberIds"]{
        if input.get(field).is_some_and(|v|!v.is_null()&&!v.as_array().is_some_and(|rows|rows.len()<=200)){return Err(Error::Shape);}
    }
    let id=s(&input,"id");
    let original=if id.is_empty(){Value::Null}else{
        if !jmap_id(id){return Err(Error::Shape);}
        let body:String=db.query_row("SELECT raw_json FROM contacts WHERE account_id=?1 AND id=?2",params![account,id],|r|r.get(0))
            .map_err(|_|Error::Cache)?;
        serde_json::from_str(&body).map_err(|_|Error::Cache)?
    };
    let view=if id.is_empty(){Value::Null}else{super::native_pim_forms::contact(db,account,id).map_err(|_|Error::Cache)?};
    if view["readOnly"].as_bool()==Some(true){return Err(Error::Shape);}
    let kind=match s(&input,"kind"){""=>"individual",actual@("individual"|"org"|"group")=>actual,_=>return Err(Error::Shape)};
    let mut result=Map::new();
    result.insert("kind".into(),json!(kind));
    let now=chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs,true);
    result.insert("updated".into(),json!(now));
    if kind=="group" {
        if t(&input,"given").is_empty(){return Err(Error::Shape);}
        result.insert("name".into(),json!({"full":t(&input,"given")}));
        let mut group=Map::new();
        let mut query=db.prepare_cached("SELECT uid FROM contacts WHERE account_id=?1 AND id=?2").map_err(|_|Error::Cache)?;
        for member in items(&input,"memberIds"){
            let id=member.as_str().filter(|s|jmap_id(s)).ok_or(Error::Shape)?;
            let uid:String=query.query_row(params![account,id],|r|r.get(0)).map_err(|_|Error::Cache)?;
            // No silently dropped members and no hidden extra write: Go
            // repairs a missing UID in a separate acknowledged round.
            if uid.is_empty(){return Err(Error::Cache);}
            group.insert(uid,json!(true));
        }
        result.insert("members".into(),json!(group));
    }else{
        let org=t(&input,"organization");
        if kind=="org"&&org.is_empty()||kind!="org"&&t(&input,"given").is_empty()&&t(&input,"surname").is_empty()&&org.is_empty(){return Err(Error::Shape);}
        if !same(&input,&view,&["prefix","given","middle","surname","suffix","organization","kind"]){
            let fields=[("title","prefix"),("given","given"),("given2","middle"),("surname","surname"),("generation","suffix")];
            let components=fields.into_iter().filter_map(|(role,key)|{
                let value=t(&input,key);(!value.is_empty()&&kind!="org").then(||json!({"kind":role,"value":value}))
            }).collect::<Vec<_>>();
            let name=if components.is_empty(){json!({"full":org})}else{
                let ordered=["prefix","surname","middle","given","suffix"].into_iter().map(|k|t(&input,k)).collect::<String>();
                let full=if ordered.chars().any(|c|c>='\u{2e80}') {ordered}else{
                    ["prefix","given","middle","surname","suffix"].into_iter().map(|k|t(&input,k)).filter(|x|!x.is_empty()).collect::<Vec<_>>().join(" ")
                };
                json!({"components":components,"isOrdered":true,"full":full})
            };
            result.insert("name".into(),name);
        }
        if !same(&input,&view,&["nickname"]){
            result.insert("nicknames".into(),one("n0",if t(&input,"nickname").is_empty(){Value::Null}else{json!({"name":t(&input,"nickname")})}));
        }
        if !same(&input,&view,&["organization","department"]){
            let mut orgs=if org.is_empty(){Value::Null}else{json!({"name":org})};
            if !org.is_empty()&&!t(&input,"department").is_empty(){orgs["units"]=json!([{"name":t(&input,"department")}]);}
            result.insert("organizations".into(),one("o0",orgs));
        }
        if !same(&input,&view,&["jobTitle","role"]){
            let mut titles=Map::new();
            for (idx,key,kind) in [("t0","jobTitle","title"),("t1","role","role")]{
                if !t(&input,key).is_empty(){titles.insert(idx.into(),json!({"name":t(&input,key),"kind":kind}));}
            }
            result.insert("titles".into(),map_or_null(titles));
        }
        for (field,prefix,target) in [("emails","e","address"),("phones","p","number"),("personalInfo","pi","value")]{
            let mut values=Map::new();
            for (idx,item) in items(&input,field).enumerate(){
                let raw=t(item,"value");if raw.is_empty(){continue;}
                if field=="emails"&&(!raw.contains('@')||raw.chars().any(char::is_whitespace)){return Err(Error::Shape);}
                let key=s(item,"key");
                let (key_out,mut out,fresh)=entry(&original,&values,field,key,prefix,idx)?;
                let prior=original_row(&view,field,key,None).unwrap_or(&Value::Null);
                put(&mut out,fresh,raw!=t(prior,"value"),target,json!(raw));
                for (attr,prop,scalar) in match field{
                    "emails"=>vec![("context","contexts",false),("label","label",true)],
                    "phones"=>vec![("context","contexts",false),("feature","features",false),("label","label",true)],
                    _=>vec![("kind","kind",true),("level","level",true)],
                }{
                    let value=t(item,attr);put(&mut out,fresh,value!=t(prior,attr),prop,if scalar{opt(value)}else{context(value)});
                }
                values.insert(key_out,json!(out));
            }
            retain_unexposed(&mut values,&original,&view,field,field,None);
            let next=map_or_null(values);
            if next!=original[field]{result.insert(field.into(),next);}
        }
        let mut addresses=Map::new();
        for (idx,item) in items(&input,"addresses").enumerate(){
            let pairs=[("name","street"),("locality","locality"),("region","region"),("postcode","postcode"),("country","country")];
            let components=pairs.into_iter().filter_map(|(kind,field)|{
                let value=t(item,field);(!value.is_empty()).then(||json!({"kind":kind,"value":value}))
            }).collect::<Vec<_>>();
            if components.is_empty()&&t(item,"full").is_empty(){continue;}
            let old_key=s(item,"key");let (key,mut row,fresh)=entry(&original,&addresses,"addresses",old_key,"a",idx)?;
            let prior=original_row(&view,"addresses",old_key,None).unwrap_or(&Value::Null);
            if fresh||!same(item,prior,&["street","locality","region","postcode","country","full"]){
                for k in ["components","isOrdered","defaultSeparator","full"]{row.remove(k);}
                if components.is_empty(){row.insert("full".into(),json!(t(item,"full")));}
                else{
                    row.insert("components".into(),json!(components));row.insert("isOrdered".into(),json!(true));
                    row.insert("defaultSeparator".into(),json!(", "));
                }
            }
            put(&mut row,fresh,t(item,"context")!=t(prior,"context"),"contexts",context(t(item,"context")));
            addresses.insert(key,json!(row));
        }
        retain_unexposed(&mut addresses,&original,&view,"addresses","addresses",None);
        let value=map_or_null(addresses);if value!=original["addresses"]{result.insert("addresses".into(),value);}
        let mut links=Map::new();let mut services=Map::new();
        for (idx,item) in items(&input,"onlineServices").enumerate(){
            let uri=t(item,"uri");if uri.is_empty(){continue;}
            let old_link=item["link"].as_bool().unwrap_or(false);
            let link=old_link&&t(item,"service").is_empty();
            let (list,kind,prefix)=if link{(&mut links,"links","l")}else{(&mut services,"onlineServices","os")};
            let original_key=if old_link&&!link{""}else{s(item,"key")};
            let (key,mut out,fresh)=entry(&original,list,kind,original_key,prefix,idx)?;
            let prior=original_row(&view,"onlineServices",original_key,Some(link)).unwrap_or(&Value::Null);
            if fresh||uri!=t(prior,"uri"){out.remove("user");out.insert("uri".into(),json!(uri));}
            for field in ["label","service"]{
                if field=="service"&&link{continue;}
                put(&mut out,fresh,t(item,field)!=t(prior,field),field,opt(t(item,field)));
            }
            list.insert(key,json!(out));
        }
        retain_unexposed(&mut links,&original,&view,"links","onlineServices",Some(true));
        retain_unexposed(&mut services,&original,&view,"onlineServices","onlineServices",Some(false));
        for (key,new) in [("links",map_or_null(links)),("onlineServices",map_or_null(services))]{
            if new!=original[key]{result.insert(key.into(),new);}
        }
        let mut dates=Map::new();
        for (idx,item) in items(&input,"anniversaries").enumerate(){
            let date=t(item,"date");if date.is_empty(){continue;}
            let old_key=s(item,"key");let (key,mut out,fresh)=entry(&original,&dates,"anniversaries",old_key,"an",idx)?;
            let prior=original_row(&view,"anniversaries",old_key,None).unwrap_or(&Value::Null);
            let kind=if s(item,"kind").is_empty(){"birth"}else{s(item,"kind")};
            put(&mut out,fresh,kind!=s(prior,"kind"),"kind",json!(kind));
            if fresh||date!=t(prior,"date"){out.insert("date".into(),as_json_date(date)?);}
            dates.insert(key,json!(out));
        }
        retain_unexposed(&mut dates,&original,&view,"anniversaries","anniversaries",None);
        let value=map_or_null(dates);if value!=original["anniversaries"]{result.insert("anniversaries".into(),value);}
        fn keywords(r:&Value)->BTreeSet<String>{
            items(r,"keywords").filter_map(Value::as_str).map(str::trim).filter(|s|!s.is_empty())
                .map(str::to_owned).collect()
        }
        let tags=keywords(&input);
        if tags!=keywords(&view){
            result.insert("keywords".into(),map_or_null(tags.into_iter().map(|k|(k,json!(true))).collect()));
        }
        if !same(&input,&view,&["notes"]){
            result.insert("notes".into(),one("n0",if t(&input,"notes").is_empty(){Value::Null}else{json!({"note":t(&input,"notes")})}));
        }
        if id.is_empty()||input["photoChanged"].as_bool()==Some(true){
            let mut media=Map::new();let mut photo_key="photo".to_owned();
            for (key,item) in original["media"].as_object().into_iter().flatten(){
                if s(item,"kind")=="photo"{photo_key=key.clone();}
                else{media.insert(key.clone(),item.clone());}
            }
            let item=photo(s(&input,"photo"))?;
            if !item.is_null(){media.insert(photo_key,item);}
            result.insert("media".into(),map_or_null(media));
        }
    }
    let book=s(&input,"addressBookId");
    if !book.is_empty(){
        if !jmap_id(book){return Err(Error::Shape);}
        result.insert("addressBookIds".into(),json!({(book):true}));
    }
    if id.is_empty(){
        if book.is_empty(){return Err(Error::Shape);}
        result.insert("@type".into(),json!("Card"));result.insert("uid".into(),json!(uuid()?));
        result.insert("version".into(),json!("1.0"));result.retain(|_,v|!v.is_null());
        Ok(create(Kind::Contact,"new",Value::Object(result),true))
    }else{Ok(update(Kind::Contact,id.to_owned(),Value::Object(result),true))}
}

