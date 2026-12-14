//! Native Wry to Cocoa handoff. Opt-in only after the original Apple
//! candidate archive is separately linked and proved.
use std::{borrow::Cow,ffi::c_void,sync::Arc};
use tauri::{Runtime,Webview,http};
use crate::original_abi::BridgeError;

unsafe extern "C" {
    fn CzlAppleInstallTauriWK(view:*mut c_void,digest:*const u8,len:usize)->i32;
    fn CzlAppleRetireTauriWK(view:*mut c_void);
}
pub(crate) fn register_assets<R:Runtime>(builder:tauri::Builder<R>)->tauri::Builder<R>{
    builder.register_uri_scheme_protocol("czl-original",|ctx,request|{
        let source=if ctx.webview_label()=="czlmail-original"&&request.method()==http::Method::GET{
            let uri=request.uri().to_string();
            super::original_apple_ffi::asset_for_tauri(&uri).ok()
        }else{None};
        let Some(exact)=source else{
            let mut r=http::Response::new(Cow::Borrowed(&b""[..]));
            *r.status_mut()=http::StatusCode::NOT_FOUND;
            return r;
        };
        let mut r=http::Response::new(Cow::Borrowed(exact.bytes));
        r.headers_mut().insert(http::header::CONTENT_TYPE,http::HeaderValue::from_static(exact.mime));
        match http::HeaderValue::from_str(&exact.content_security_policy){
            Ok(csp)=>{r.headers_mut().insert("content-security-policy",csp);}
            Err(_)=>{*r.status_mut()=http::StatusCode::FORBIDDEN;*r.body_mut()=Cow::Borrowed(&b""[..]);}
        };
        r.headers_mut().insert("x-content-type-options",http::HeaderValue::from_static("nosniff"));
        r
    })
}
pub(crate) fn attach<R:Runtime>(
    webview:&Webview<R>,asset_digest:[u8;32],on_native_result:Arc<dyn Fn(Result<(),BridgeError>)+Send+Sync>,
)->Result<(),BridgeError>{
    if webview.label()!="czlmail-original"{return Err(BridgeError::Frame);}
    webview.with_webview(move |native|{
        let pointer=native.inner();
        if pointer.is_null(){on_native_result(Err(BridgeError::Frame));return;}
        // SAFETY: Tauri dispatch runs on the Wry native UI thread with a
        // live WKWebView for this exact label. No pointer enters JS/IPC.
        let result=unsafe{CzlAppleInstallTauriWK(pointer,asset_digest.as_ptr(),asset_digest.len())};
        on_native_result(if result==1 {Ok(())}else{Err(BridgeError::Frame)});
    }).map_err(|_|BridgeError::Unavailable)
}
pub(crate) fn retire<R:Runtime>(webview:&Webview<R>)->Result<(),BridgeError>{
    if webview.label()!="czlmail-original"{return Err(BridgeError::Frame);}
    webview.with_webview(|native|{
        let pointer=native.inner();
        if !pointer.is_null(){
            // SAFETY: live native view pointer while Wry owns its closure.
            unsafe{CzlAppleRetireTauriWK(pointer)};
        }
    }).map_err(|_|BridgeError::Unavailable)
}

