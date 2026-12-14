//! Original Tauri protocol and command registration for a native launcher
//! with frame evidence. This is not called by the normal Wails app or the
//! existing Tauri preview, and it never infers sender frame from its label.
use crate::{
    legacy_owner::ProfileUse,
    native_mail_worker::NativeMailWorker,
    original_abi::BridgeError,
    original_assets::{AssetIndex,BakedPin,EmbeddedAsset,NATIVE_ORIGIN,WINDOWS_ORIGIN},
    original_window::{NativeFrame,OriginalWindow},
    platform_http::PinnedHosts,
};
use czlmail_core::{native_oauth::ApprovedOrigins,profile_session::ProfileNamespace};
use std::path::PathBuf;
use serde::Deserialize;
use std::{sync::Arc,borrow::Cow};
use tauri::{Builder,Runtime,Webview,ipc::{InvokeBody,InvokeMessage},http};

/// Platform-proof object specifically supplied by the OS WebView owner.
/// On platforms where only a top-level URL can be inspected, the owner
/// must return None. A browser argument/header is never sufficient.
pub(crate) trait FrameEvidence<R:Runtime>:Send+Sync+'static {
    fn identify(&self,message:&InvokeMessage<R>)->Option<OwnedFrame>;
    fn stop_window(&self,label:&str)->Option<u64>;
    fn navigating(&self,view:&Webview<R>,url:&str)->Option<OwnedFrame>;
    /// Installs into the proven top document's main world before scripts,
    /// not via a late eval after the original framework already loaded.
    fn set_next_initialization(&self,view:&Webview<R>,source:String)->Result<(),()>;
}
pub(crate) struct OwnedFrame {
    pub window:String,pub url:String,pub native_window:u64,pub document:u64,
    pub is_main_frame:bool,pub asset:[u8;32],
}
impl OwnedFrame {
    fn as_frame(&self)->NativeFrame<'_> {
        NativeFrame {window:&self.window,url:&self.url,native_window:self.native_window,document:self.document,
            is_main_frame:self.is_main_frame,export:self.asset}
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {token:String,method:String,args:String}

/// One launch preparation boundary. It cannot be called from a WebView
/// and every missing platform proof/export fails before opening a profile.
/// Platform startup must retain the returned native owner across run/exit.
pub(crate) fn prepare<R:Runtime>(
    builder:Builder<R>,frame:Arc<dyn FrameEvidence<R>>,pin:BakedPin,files:&'static [EmbeddedAsset],
    namespace:ProfileNamespace,profile_root:PathBuf,profile_use:ProfileUse,allowed:ApprovedOrigins,
    pins:PinnedHosts,
)->Result<(Builder<R>,Arc<OriginalWindow>),BridgeError> {
    let assets=AssetIndex::from_baked(pin,files).map_err(|_|BridgeError::Frame)?;
    let installed=matches!(&profile_use,ProfileUse::InstalledProfile(_));
    let worker=NativeMailWorker::start(namespace,profile_root,allowed,pins,profile_use)
        .map_err(|_|BridgeError::Owner)?;
    let original=Arc::new(OriginalWindow::new(assets,worker));
    // The restore pass is a native decision only. A detached source review
    // never touches the system vault even with an original-looking config.
    if installed{original.restore_saved_sessions()?;}
    Ok((attach(builder,Arc::clone(&original),frame),original))
}

fn attach<R:Runtime>(
    builder:Builder<R>,original:Arc<OriginalWindow>,frame:Arc<dyn FrameEvidence<R>>,
)->Builder<R> {
    let serving=Arc::clone(&original);
    let commands=Arc::clone(&original);
    let verify=Arc::clone(&frame);
    let lifecycle=Arc::clone(&original);
    let navigation=Arc::clone(&frame);
    let closed=Arc::clone(&frame);
    builder.register_uri_scheme_protocol("czl-original",move |ctx,request| {
        let reply=if ctx.webview_label()=="czlmail-original"&&request.method()==http::Method::GET {
            let mut url=request.uri().to_string();
            // Wry maps custom protocols on Windows to the registered
            // scheme.localhost origin. No other schemes or hosts are aliases.
            if let Some(relative)=url.strip_prefix("czl-original://localhost/") {
                url=format!("{NATIVE_ORIGIN}/{relative}");
            }
            serving.static_asset(&url).ok()
        } else {None};
        let Some(reply)=reply else {
            let mut blank=http::Response::new(Cow::Borrowed(&b""[..]));
            *blank.status_mut()=http::StatusCode::NOT_FOUND;return blank;
        };
        let mut response=http::Response::new(Cow::Borrowed(reply.bytes));
        response.headers_mut().insert(http::header::CONTENT_TYPE,http::HeaderValue::from_static(reply.mime));
        if let Ok(csp)=http::HeaderValue::from_str(&reply.content_security_policy) {
            response.headers_mut().insert("content-security-policy",csp);
        } else {*response.status_mut()=http::StatusCode::FORBIDDEN;*response.body_mut()=Cow::Borrowed(&b""[..]);}
        response.headers_mut().insert("x-content-type-options",http::HeaderValue::from_static("nosniff"));
        response.headers_mut().insert("referrer-policy",http::HeaderValue::from_static("no-referrer"));
        response
    }).plugin(tauri::plugin::Builder::new("czl-original-boundary").on_navigation(move |view,url| {
        if view.label()!="czlmail-original" {return true;}
        let url=url.as_str();
        if !url.starts_with(NATIVE_ORIGIN)&&!url.starts_with(WINDOWS_ORIGIN) {return false;}
        let Some(observed)=navigation.navigating(view,url) else {return false;};
        lifecycle.document_started(observed.native_window);
        let Ok(preload)=lifecycle.document_ready(observed.as_frame()) else {return false;};
        navigation.set_next_initialization(view,preload).is_ok()
    }).build()).on_window_event(move |window,event| {
        if window.label()=="czlmail-original" &&
            matches!(event,tauri::WindowEvent::CloseRequested{..}|tauri::WindowEvent::Destroyed) &&
            let Some(id)=closed.stop_window(window.label()) {original.window_closed(id);}
    }).invoke_handler(move |invocation| {
        if invocation.message.command()!="czl_original" {return false;}
        let Some(sender)=verify.identify(&invocation.message) else {
            invocation.resolver.reject("native document not verified");return true;
        };
        let Some(args)=(match invocation.message.payload() {
            InvokeBody::Json(data)=>serde_json::from_value::<Envelope>(data.clone()).ok(),
            InvokeBody::Raw(_)=>None,
        }) else {
            invocation.resolver.reject("invalid native arguments");return true;
        };
        let original=Arc::clone(&commands);
        invocation.resolver.respond_async(async move {
            let work=tauri::async_runtime::spawn_blocking(move || {
                original.receive(sender.as_frame(),&args.token,&args.method,args.args.as_bytes())
            }).await.map_err(|_| "native worker unavailable")?;
            work.map_err(|error| match error {
                BridgeError::WriteUnconfirmed=>"服务器未确认是否已完成，请勿重复提交",
                BridgeError::NoTrashMailbox=>"account has no trash mailbox",
                BridgeError::Note(cause)=>cause.wire(),
                BridgeError::Original(message)=>message,
                _=>"native method could not complete",
            })
        });
        true
    })
}
