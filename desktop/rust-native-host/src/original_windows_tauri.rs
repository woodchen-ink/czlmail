//! Windows original owner integration with Tauri's real WebView2
//! controller. Candidate only: never registered by the existing preview.
use std::{borrow::Cow,ffi::c_void,sync::{Arc,Mutex}};
use tauri::{Runtime,Webview,http};
use windows_core::Interface;
use crate::original_abi::BridgeError;

unsafe extern "C" {
    fn CzlWinAttachWebView2(controller:*mut c_void)->*mut c_void;
    fn CzlWinDetachWebView2(handle:*mut c_void);
}
#[derive(Clone,Default)]
pub(crate) struct Candidate(Arc<Mutex<Option<usize>>>);
impl Candidate {
    pub(crate) fn attach<R:Runtime>(
        &self,view:&Webview<R>,ack:Arc<dyn Fn(Result<(),BridgeError>)+Send+Sync>,
    )->Result<(),BridgeError>{
        if view.label()!="czlmail-original"{return Err(BridgeError::Frame);}
        let state=self.0.clone();
        view.with_webview(move |native|{
            let Ok(mut slot)=state.lock() else{ack(Err(BridgeError::Unavailable));return;};
            if slot.is_some(){ack(Err(BridgeError::Lease));return;}
            let controller=native.controller();
            // SAFETY: wry hands out the real ICoreWebView2Controller in
            // its native UI closure. The C++ shim QIs AddRef'd COM objects
            // and uses them on this same apartment only.
            let handle=unsafe{CzlWinAttachWebView2(controller.as_raw())};
            if handle.is_null(){ack(Err(BridgeError::Frame));return;}
            *slot=Some(handle as usize);drop(slot);ack(Ok(()));
        }).map_err(|_|BridgeError::Unavailable)
    }
    pub(crate) fn retire<R:Runtime>(&self,view:&Webview<R>)->Result<(),BridgeError>{
        let state=self.0.clone();
        view.with_webview(move |_|{
            let Some(handle)=state.lock().ok().and_then(|mut slot|slot.take())else{return;};
            // SAFETY: used exactly once on the original STA, after native
            // callbacks/candidate windows are going away.
            unsafe{CzlWinDetachWebView2(handle as *mut c_void)};
        }).map_err(|_|BridgeError::Unavailable)
    }
}
pub(crate) fn static_assets<R:Runtime>(builder:tauri::Builder<R>)->tauri::Builder<R>{
    builder.register_uri_scheme_protocol("czl-original",|ctx,request|{
        let served=if ctx.webview_label()=="czlmail-original"&&request.method()==http::Method::GET{
            let uri=request.uri().to_string();
            let abi=if let Some(relative)=uri.strip_prefix("czl-original://localhost/"){
                format!("https://czl-original.localhost/{relative}")
            }else{uri};
            super::original_windows_ffi::asset(&abi).ok()
        }else{None};
        let Some(asset)=served else{
            let mut r=http::Response::new(Cow::Borrowed(&b""[..]));
            *r.status_mut()=http::StatusCode::NOT_FOUND;
            return r;
        };
        let mut r=http::Response::new(Cow::Borrowed(asset.bytes));
        r.headers_mut().insert(http::header::CONTENT_TYPE,http::HeaderValue::from_static(asset.mime));
        if let Ok(csp)=http::HeaderValue::from_str(&asset.content_security_policy){
            r.headers_mut().insert("content-security-policy",csp);
        }else{*r.status_mut()=http::StatusCode::FORBIDDEN;*r.body_mut()=Cow::Borrowed(&b""[..]);}
        r.headers_mut().insert("x-content-type-options",http::HeaderValue::from_static("nosniff"));
        r
    })
}

