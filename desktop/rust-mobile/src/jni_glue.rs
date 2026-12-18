//! Android 的 JNI 入口 (替代 Go 版的 `desktop/mobile_jni_android.c`): `net.czl.mail.core.Native` 的 native 方法,
//! 以及把内核的事件与宿主请求回调到 Java (`Native.onEvent` / `Native.onHost`)。
//! 方法名与签名与 C 版相同, Java 侧不用改。
//!
//! 字符串一律以 UTF-8 字节数组 (`byte[]`) 过 JNI, 不用 `jstring`: JNI 的 `NewStringUTF` / `GetStringUTFChars`
//! 用的是 "modified UTF-8", 邮件里常见的 emoji (4 字节 UTF-8) 进出都会出错, CheckJNI 下直接让进程崩溃。
//!
//! 在桌面目标上也编译 (只为编译检查); iOS 不带 JNI。

use std::ffi::c_void;
use std::sync::{Arc, OnceLock};

use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteArray, JClass, JObject, JValue};
use jni::refs::Global;
use jni::sys::{JNI_ERR, JNI_VERSION_1_6, jint, jlong};
use jni::{Env, EnvUnowned, JavaVM, jni_sig, jni_str};

use crate::bridge::Native;
use crate::kernel;

/// `JNI_OnLoad` 里找好的类: 内核线程上调 `FindClass` 用的是系统类加载器, 找不到应用的类。
struct Classes {
    native: Global<JClass<'static>>,
    response: Global<JClass<'static>>,
}

static CLASSES: OnceLock<Classes> = OnceLock::new();

/// 加载 `libczlcore.so` 时由 JVM 调用: 记下 JavaVM 并找好回调要用的类。
///
/// # Safety
/// 只由 JVM 在加载本库时调用, `vm` 是有效的 JavaVM 指针。
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn JNI_OnLoad(
    vm: *mut jni::sys::JavaVM,
    _reserved: *mut c_void,
) -> jint {
    if vm.is_null() {
        return JNI_ERR;
    }
    // SAFETY: JVM 传来的指针有效且在进程内一直有效; from_raw 同时登记全局的 JavaVM。
    let vm = unsafe { JavaVM::from_raw(vm) };
    let found = vm.attach_current_thread(|env| -> jni::errors::Result<Classes> {
        let native = env.find_class(jni_str!("net/czl/mail/core/Native"))?;
        let response = env.find_class(jni_str!("net/czl/mail/core/LocalResponse"))?;
        Ok(Classes {
            native: env.new_global_ref(native)?,
            response: env.new_global_ref(response)?,
        })
    });
    match found {
        Ok(classes) => {
            let _ = CLASSES.set(classes);
            JNI_VERSION_1_6
        }
        Err(_) => JNI_ERR,
    }
}

/// 经 JNI 回调 Java 的 `Native.onEvent` / `Native.onHost`。回调可能来自任意内核线程,
/// 线程首次回调时挂到 JVM 上 (线程结束时自动卸下)。Java 抛的异常被截住并清掉, 只记日志。
struct JniCallbacks;

impl JniCallbacks {
    fn with_native(
        what: &str,
        f: impl FnOnce(&mut Env, &Global<JClass<'static>>) -> jni::errors::Result<()>,
    ) {
        let Some(classes) = CLASSES.get() else {
            return;
        };
        let result = JavaVM::singleton().and_then(|vm| {
            vm.attach_current_thread(|env| -> jni::errors::Result<()> { f(env, &classes.native) })
        });
        if let Err(err) = result {
            tracing::warn!(%err, what, "jni callback");
        }
    }
}

impl Native for JniCallbacks {
    fn emit(&self, name: &str, args: &str) {
        Self::with_native("onEvent", |env, class| {
            let name = env.byte_array_from_slice(name.as_bytes())?;
            let args = env.byte_array_from_slice(args.as_bytes())?;
            env.call_static_method(
                class,
                jni_str!("onEvent"),
                jni_sig!("([B[B)V"),
                &[JValue::Object(&name), JValue::Object(&args)],
            )?;
            Ok(())
        });
    }

    fn host(&self, id: i64, kind: &str, payload: &str) {
        Self::with_native("onHost", |env, class| {
            let kind = env.byte_array_from_slice(kind.as_bytes())?;
            let payload = env.byte_array_from_slice(payload.as_bytes())?;
            env.call_static_method(
                class,
                jni_str!("onHost"),
                jni_sig!("(J[B[B)V"),
                &[
                    JValue::Long(id),
                    JValue::Object(&kind),
                    JValue::Object(&payload),
                ],
            )?;
            Ok(())
        });
    }
}

fn text(env: &Env, bytes: &JByteArray) -> jni::errors::Result<String> {
    if bytes.is_null() {
        return Ok(String::new());
    }
    let raw = env.convert_byte_array(bytes)?;
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

/// 在 `start` 之前设置内核看到的环境变量 (HOME 决定配置与缓存库的位置, TZ 决定本地时间)。
#[unsafe(no_mangle)]
pub extern "system" fn Java_net_czl_mail_core_Native_setenv<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    key: JByteArray<'local>,
    value: JByteArray<'local>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let (key, value) = (text(env, &key)?, text(env, &value)?);
        if key.is_empty() || key.contains('=') || key.contains('\0') || value.contains('\0') {
            return Ok(());
        }
        // SAFETY: Java 侧只在加载本库后、`start` 之前调用 (Core.configureEnvironment), 那时内核还没有线程;
        // Java 代码读环境变量不经 libc 的 environ (System.getenv 在 JVM 启动时就复制好了)。
        unsafe { std::env::set_var(key, value) };
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 把应用的 `Context` 交给 TLS 证书校验器。
///
/// Android 上证书由系统的信任管理器校验 (系统证书库加用户自己装的 CA), `rustls-platform-verifier`
/// 要经 JNI 调它随 APK 带的 Java 组件 (`org.rustls.platformverifier`, 见 `android/native/app/build.gradle`),
/// 为此得先拿到 JavaVM、`Context` 与应用的类加载器。**没初始化时第一次 TLS 握手就 panic**,
/// 所以放在启动内核之前 (恢复会话就会发请求)。
#[cfg(target_os = "android")]
fn init_tls(env: &mut Env, context: JObject) -> jni::errors::Result<()> {
    rustls_platform_verifier::android::init_with_env(env, context)
}

#[cfg(not(target_os = "android"))]
fn init_tls(_env: &mut Env, _context: JObject) -> jni::errors::Result<()> {
    Ok(())
}

/// 启动内核。只有第一次调用生效; 由 Java 在后台线程调用, `context` 为应用的 `Context`。
#[unsafe(no_mangle)]
pub extern "system" fn Java_net_czl_mail_core_Native_start<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    context: JObject<'local>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        init_tls(env, context)?;
        kernel::start_guarded(Arc::new(JniCallbacks));
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 调界面方法。返回值首字节 `'0'` 表示成功 (其后是结果 JSON), `'1'` 表示失败 (其后是错误文本)。
#[unsafe(no_mangle)]
pub extern "system" fn Java_net_czl_mail_core_Native_call<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    method: JByteArray<'local>,
    args: JByteArray<'local>,
) -> JByteArray<'local> {
    env.with_env(|env| -> jni::errors::Result<JByteArray<'local>> {
        let (method, args) = (text(env, &method)?, text(env, &args)?);
        let (flag, body) = match kernel::call(&method, &args) {
            Ok(out) => (b'0', out),
            Err(err) => (b'1', err),
        };
        let mut out = Vec::with_capacity(body.len() + 1);
        out.push(flag);
        out.extend_from_slice(body.as_bytes());
        env.byte_array_from_slice(&out)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 处理一次本地路径请求, 返回 `LocalResponse(int status, byte[] headersJson, byte[] body)`。
#[unsafe(no_mangle)]
pub extern "system" fn Java_net_czl_mail_core_Native_serve<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    method: JByteArray<'local>,
    url: JByteArray<'local>,
    headers: JByteArray<'local>,
) -> JObject<'local> {
    env.with_env(|env| -> jni::errors::Result<JObject<'local>> {
        let (method, url, headers) = (text(env, &method)?, text(env, &url)?, text(env, &headers)?);
        let response = kernel::serve(&method, &url, &headers);
        let header_json = crate::local::headers_json(&response);
        let hs = env.byte_array_from_slice(header_json.as_bytes())?;
        let body = env.byte_array_from_slice(&response.body)?;
        let Some(classes) = CLASSES.get() else {
            return Err(jni::errors::Error::NullPtr("LocalResponse class"));
        };
        env.new_object(
            &classes.response,
            jni_sig!("(I[B[B)V"),
            &[
                JValue::Int(jint::from(response.status)),
                JValue::Object(&hs),
                JValue::Object(&body),
            ],
        )
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 答复内核的宿主请求。原生壳可以在 `onHost` 回调里直接调它 (凭据请求就是这样)。
#[unsafe(no_mangle)]
pub extern "system" fn Java_net_czl_mail_core_Native_hostReply<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    id: jlong,
    reply: JByteArray<'local>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let reply = text(env, &reply)?;
        kernel::host_reply(id, &reply);
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 系统交来的链接 (`czlmail://`、`mailto:`)。
#[unsafe(no_mangle)]
pub extern "system" fn Java_net_czl_mail_core_Native_openURL<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    url: JByteArray<'local>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let url = text(env, &url)?;
        kernel::open_url(&url);
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 程序回到前台。
#[unsafe(no_mangle)]
pub extern "system" fn Java_net_czl_mail_core_Native_resume<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
) {
    env.with_env(|_env| -> jni::errors::Result<()> {
        kernel::resume();
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 用户点开了本程序发出的通知。
#[unsafe(no_mangle)]
pub extern "system" fn Java_net_czl_mail_core_Native_notificationActivated<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    action_id: JByteArray<'local>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let action_id = text(env, &action_id)?;
        kernel::notification_activated(&action_id);
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}
