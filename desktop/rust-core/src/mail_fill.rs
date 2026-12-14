//! Native mailbox history fill and missing metadata only. Legacy Go
//! cursor, locally attached bodies and writes remain distinct.
use crate::{mail_store::jmap_id,mail_sync::WireError};
use serde_json::{Value,json};
use std::collections::BTreeSet;

#[derive(Clone,Copy)]
pub enum PageScope<'a> { Mailbox(&'a str), Unread(&'a [String]) }

pub struct PageQuery<'a> { account:&'a str,filter:Value,position:i64,limit:usize,total:bool }
impl<'a> PageQuery<'a> {
    pub fn new(account:&'a str,scope:PageScope<'_>,position:i64,limit:usize)
        ->Result<Option<Self>,WireError>
    {
        if !jmap_id(account) || !(1..=500).contains(&limit) || position<0 { return Err(WireError::Unexpected); }
        let filter=match scope {
            PageScope::Mailbox(id) if jmap_id(id)=>json!({"inMailbox":id}),
            PageScope::Unread([])=>return Ok(None),
            PageScope::Unread(ids) if ids.len()<=200 && ids.iter().all(|id| jmap_id(id))=>{
                let mut clauses=ids.iter().map(|id| json!({"inMailbox":id})).collect::<Vec<_>>();
                let mailbox=if clauses.len()==1 {clauses.remove(0)} else {
                    json!({"operator":"OR","conditions":clauses})
                };
                json!({"operator":"AND","conditions":[mailbox,{"notKeyword":"$seen"}]})
            }
            _=>return Err(WireError::Unexpected),
        };
        Ok(Some(Self {account,filter,position,limit,total:false}))
    }
    pub fn require_total(mut self)->Self {self.total=true;self}
    pub fn wire(&self)->Value {
        json!({"using":["urn:ietf:params:jmap:core","urn:ietf:params:jmap:mail"],"methodCalls":[
            ["Email/query",{"accountId":self.account,"filter":self.filter,
                "sort":[{"property":"receivedAt","isAscending":false}],
                "position":self.position,"limit":self.limit,"calculateTotal":self.total},"page"]
        ]})
    }
    pub fn decode(&self,raw:&[u8])->Result<Vec<String>,WireError> {
        self.decode_with_total(raw).map(|(ids,_)|ids)
    }
    pub fn decode_with_total(&self,raw:&[u8])->Result<(Vec<String>,u64),WireError>{
        let response:Value=serde_json::from_slice(raw).map_err(|_| WireError::Unexpected)?;
        let Some([entry])=response["methodResponses"].as_array().map(Vec::as_slice)
            else { return Err(WireError::Unexpected); };
        let Some([method,body,tag])=entry.as_array().map(Vec::as_slice)
            else { return Err(WireError::Unexpected); };
        if method.as_str()!=Some("Email/query") || tag.as_str()!=Some("page") ||
            body["accountId"].as_str()!=Some(self.account) || body["position"].as_i64()!=Some(self.position) {
            return Err(WireError::Unexpected);
        }
        let ids=body["ids"].as_array().ok_or(WireError::Unexpected)?;
        if ids.len()>self.limit { return Err(WireError::Unexpected); }
        let mut seen=BTreeSet::new();
        let ids=ids.iter().map(|v| {
            let id=v.as_str().ok_or(WireError::Unexpected)?;
            if !jmap_id(id) || !seen.insert(id) { return Err(WireError::Unexpected); }
            Ok(id.to_owned())
        }).collect::<Result<Vec<_>,_>>()?;
        let total=if self.total{body["total"].as_u64().unwrap_or(0)}else{0};
        Ok((ids,total))
    }
}
