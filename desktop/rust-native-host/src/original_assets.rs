//! Immutable original Next export verification. Only already embedded
//! assets are served; an unaudited or missing export keeps the native
//! original-app route closed.
use sha2::{Digest,Sha256};
use std::collections::{BTreeMap,BTreeSet};

const MAX_ASSETS:usize=20_000;
const MAX_TOTAL:usize=384<<20;
const MAX_HTML:usize=4<<20;
pub const WINDOWS_ORIGIN:&str="https://czl-original.localhost";
pub const NATIVE_ORIGIN:&str="czl-original://app";

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum AssetError { Unpinned, Missing, Hash, Path, Origin, Policy }
pub struct EmbeddedAsset {
    pub path:&'static str,pub data:&'static [u8],pub sha256:[u8;32],
    // Commit to CSP script hashes of exact Next inline bootstrap scripts;
    // never use unsafe-inline to make an unaudited export start.
    pub inline_scripts:&'static [&'static str],
}
/// This pin must be baked into the native release input from an independently
/// audited original Go-era frontend export. It is not a user preference or
/// a document-origin input.
pub(crate) struct BakedPin { pub old_source:&'static str, pub manifest_sha256:[u8;32] }
pub struct AssetIndex {
    exports:BTreeMap<&'static str,&'static EmbeddedAsset>,
    manifest_sha256:[u8;32],
}
pub struct AssetReply {
    pub bytes:&'static [u8],pub mime:&'static str,pub content_security_policy:String,
}
impl AssetIndex {
    pub(crate) fn from_baked(pin:BakedPin,files:&'static [EmbeddedAsset])->Result<Self,AssetError> {
        if pin.old_source.len()!=40||!pin.old_source.bytes().all(|b|b.is_ascii_hexdigit())||
            pin.manifest_sha256==[0;32]||files.is_empty()||files.len()>MAX_ASSETS {return Err(AssetError::Unpinned);}
        let mut root=BTreeMap::new();
        let mut total=0usize;
        let mut scripts=BTreeSet::new();
        for asset in files {
            if !safe_path(asset.path)||root.insert(asset.path,asset).is_some() {return Err(AssetError::Path);}
            total=total.checked_add(asset.data.len()).ok_or(AssetError::Policy)?;
            if total>MAX_TOTAL || (asset.path.ends_with(".html")&&asset.data.len()>MAX_HTML) {return Err(AssetError::Policy);}
            let digest:[u8;32]=Sha256::digest(asset.data).into();
            if digest!=asset.sha256 {return Err(AssetError::Hash);}
            if asset.inline_scripts.len()>64 || (!asset.path.ends_with(".html")&&!asset.inline_scripts.is_empty()) {
                return Err(AssetError::Policy);
            }
            for hash in asset.inline_scripts {
                if hash.len()!=44||!hash.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'+'|b'/'|b'=')){
                    return Err(AssetError::Policy);
                }
                scripts.insert((asset.path,*hash));
            }
        }
        if !root.contains_key("index.html")||
            !root.keys().any(|path|path.starts_with("_next/static/")&&path.ends_with(".js")){
            return Err(AssetError::Missing);
        }
        let mut manifest=Sha256::new();
        manifest.update(b"czlmail-original-export-v1\0");
        manifest.update(pin.old_source.as_bytes());
        for (path,asset) in &root {
            manifest.update((path.len() as u64).to_be_bytes());manifest.update(path.as_bytes());
            manifest.update((asset.data.len() as u64).to_be_bytes());manifest.update(asset.sha256);
            let chosen=scripts.iter().filter(|(name,_)|name==path).map(|(_,hash)|*hash).collect::<Vec<_>>();
            manifest.update((chosen.len() as u64).to_be_bytes());
            for hash in chosen {manifest.update(hash.as_bytes());}
        }
        let calculated:[u8;32]=manifest.finalize().into();
        if calculated!=pin.manifest_sha256 {return Err(AssetError::Hash);}
        Ok(Self{exports:root,manifest_sha256:calculated})
    }
    pub fn digest(&self)->&[u8;32] {&self.manifest_sha256}
    pub fn main_document(&self,url:&str)->Result<(),AssetError> {
        let path=self.request_path(url)?;
        if path!="index.html" || self.exports.get(path.as_str()).is_none_or(|a|a.inline_scripts.is_empty()) {
            return Err(AssetError::Policy);
        }
        Ok(())
    }
    pub fn request_path(&self,url:&str)->Result<String,AssetError> {
        let (_,route)=absolute_route(url)?;
        let path=route.trim_start_matches('/');
        let resolved=if path.is_empty(){"index.html".to_owned()}else if path.ends_with('/') {
            format!("{path}index.html")
        } else {path.to_owned()};
        if !safe_path(&resolved)||!self.exports.contains_key(resolved.as_str()){return Err(AssetError::Missing);}
        Ok(resolved)
    }
    pub fn get(&self,url:&str)->Result<AssetReply,AssetError> {
        let path=self.request_path(url)?;
        let item=self.exports.get(path.as_str()).ok_or(AssetError::Missing)?;
        let mut csp=String::from("default-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; script-src 'self'");
        for sha in item.inline_scripts {csp.push_str(" 'sha256-");csp.push_str(sha);csp.push('\'');}
        csp.push_str("; style-src 'self' 'unsafe-inline'; img-src 'self' blob: data:; font-src 'self'; connect-src ipc: https://ipc.localhost 'self'; frame-src 'self' about:; worker-src 'self'");
        let mime=mime(item.path);
        if mime=="text/html; charset=utf-8"&&!item.path.ends_with("index.html") {return Err(AssetError::Policy);}
        Ok(AssetReply{bytes:item.data,mime,content_security_policy:csp})
    }
}
pub fn absolute_route(url:&str)->Result<(&str,&str),AssetError> {
    // Compare the exact origin including the authority separator. Never
    // accept a suffix lookalike or development/remote origins.
    for origin in [NATIVE_ORIGIN,WINDOWS_ORIGIN] {
        if let Some(path)=url.strip_prefix(origin) {
            if !path.starts_with('/')||path.starts_with("//")||path.contains(['\\','%','?','#','\0']) {
                return Err(AssetError::Origin);
            }
            return Ok((origin,path));
        }
    }
    Err(AssetError::Origin)
}
fn safe_path(path:&str)->bool {
    !path.is_empty()&&path.len()<=512&&path.split('/').all(|part|
        !part.is_empty()&&!matches!(part,"."|"..")&&part.bytes().all(|b|
            b.is_ascii_alphanumeric()||b"-._@+".contains(&b)))
}
fn mime(path:&str)->&'static str {
    match path.rsplit_once('.').map(|(_,ext)|ext) {
        Some("html")=>"text/html; charset=utf-8",Some("css")=>"text/css; charset=utf-8",
        Some("js"|"mjs")=>"text/javascript; charset=utf-8",Some("json")=>"application/json",
        Some("png")=>"image/png",Some("jpg"|"jpeg")=>"image/jpeg",Some("svg")=>"image/svg+xml",
        Some("ico")=>"image/x-icon",Some("webp")=>"image/webp",Some("woff2")=>"font/woff2",
        Some("txt")=>"text/plain; charset=utf-8",_=>"application/octet-stream",
    }
}
