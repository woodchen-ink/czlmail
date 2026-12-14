//! Native service compiler unit for the full client. Separate from the
//! released Wails application and from the locked Tauri offline preview.
//! Future original-frame host integration must pass native ownership,
//! asset provenance and default migration review before using the worker.
pub(crate) use czlmail_preview::legacy_client;
mod native_html_text;
mod native_login_flow;
mod native_mail_worker;
mod native_profile;
mod native_sse;
mod platform_http;
mod platform_keyring;

mod native_attachment_files;

mod native_eml;

mod native_smime_mime;

mod native_smime_cms;

mod native_smime_verify;

mod native_smime_ber;

mod native_calendar_clock;

mod native_pim_read;

mod native_pim_forms;

mod original_abi;

mod original_assets;

mod original_window;

#[cfg(feature = "original-tauri")]
mod original_tauri;

mod legacy_owner;

mod original_pim_edits;

mod native_notes;

mod original_contact_edits;

mod mobile_host;

// Only the candidate mobile ABI's FFI shims may handle raw pointers.
#[cfg(all(target_os = "android", feature = "android-candidate-ffi"))]
#[allow(unsafe_code)]
mod mobile_android_ffi;

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod original_apple;

#[cfg(all(any(target_os = "macos", target_os = "ios"), feature = "apple-candidate-ffi"))]
#[allow(unsafe_code)]
mod original_apple_ffi;

#[cfg(all(target_os="macos",feature="original-tauri",feature="apple-candidate-ffi"))]
#[allow(unsafe_code)]
mod original_apple_tauri;

#[cfg(all(target_os="windows",feature="windows-candidate-ffi"))]
#[allow(unsafe_code)]
mod windows_legacy_guard;

#[cfg(all(target_os="windows",feature="windows-candidate-ffi"))]
#[allow(unsafe_code)]
mod original_windows_ffi;
