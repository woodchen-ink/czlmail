//! iOS 的凭据: 直接调 Security 框架的钥匙串 (Go 版 `internal/keychain/keychain_ios.go`)。
//!
//! 条目是通用密码 (`kSecClassGenericPassword`), service / account 即服务名与用户, 内容是 UTF-8 原文;
//! 新建的条目 `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`: 解锁过一次后可读 (锁屏时的后台同步也要用凭据),
//! 不随备份迁移到别的设备。写入先 `SecItemUpdate`, 没有再 `SecItemAdd`, 与 Go 版相同,
//! 所以 Go 版存下的条目升级后照样读写。
//!
//! 不用 `security-framework` 的高层 `set_generic_password_options`: 它先 Add 再 Update,
//! 而且要把访问属性放进查询条件, 旧条目 (没有 access control 对象) 会匹配不上。

use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::CFString;
use core_foundation_sys::base::{CFTypeRef, OSStatus};
use core_foundation_sys::data::CFDataRef;
use core_foundation_sys::string::CFStringRef;
use czlmail_core::keychain::{NativeSecretError, NativeSecrets};
use security_framework_sys::access_control::kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly;
use security_framework_sys::base::{errSecItemNotFound, errSecSuccess};
use security_framework_sys::item::{
    kSecAttrAccount, kSecAttrService, kSecClass, kSecClassGenericPassword, kSecReturnData,
    kSecValueData,
};
use security_framework_sys::keychain_item::{
    SecItemAdd, SecItemCopyMatching, SecItemDelete, SecItemUpdate,
};

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    /// `security-framework-sys` 没有导出这个键。
    static kSecAttrAccessible: CFStringRef;
}

/// 钥匙串返回的错误状态。
#[derive(Debug, thiserror::Error)]
#[error("keychain status {0}")]
struct Status(OSStatus);

/// 把框架导出的常量键包成 `CFString` (不转移所有权)。
///
/// # Safety
/// `key` 必须是 Security 框架导出的、进程内一直有效的常量 CFString。
unsafe fn key(key: CFStringRef) -> CFString {
    // SAFETY: 调用方保证 key 是框架的常量 CFString; get 规则只增加引用计数, 不接管所有权。
    unsafe { CFString::wrap_under_get_rule(key) }
}

/// 查询条件: 通用密码 + service + account (Go 版 `czlQuery`)。
fn query(
    service: &str,
    user: &str,
    extra: &[(CFString, CFType)],
) -> CFDictionary<CFString, CFType> {
    // SAFETY: 下面的键与值都是 Security 框架导出的常量 CFString, 进程内一直有效。
    let mut pairs = unsafe {
        vec![
            (key(kSecClass), key(kSecClassGenericPassword).as_CFType()),
            (key(kSecAttrService), CFString::new(service).as_CFType()),
            (key(kSecAttrAccount), CFString::new(user).as_CFType()),
        ]
    };
    pairs.extend(extra.iter().cloned());
    CFDictionary::from_CFType_pairs(&pairs)
}

fn check(status: OSStatus) -> Result<(), NativeSecretError> {
    if status == errSecSuccess {
        Ok(())
    } else {
        Err(Box::new(Status(status)))
    }
}

pub(crate) struct IosKeychain;

impl NativeSecrets for IosKeychain {
    fn get(&self, service: &str, user: &str) -> Result<Option<String>, NativeSecretError> {
        // SAFETY: kSecReturnData 是框架常量。
        let ret = unsafe { key(kSecReturnData) };
        let q = query(service, user, &[(ret, CFBoolean::true_value().as_CFType())]);
        let mut result: CFTypeRef = std::ptr::null();
        // SAFETY: q 是有效的 CFDictionary, result 指向本栈上的变量; 成功时 result 是按 Create 规则返回的对象。
        let status = unsafe { SecItemCopyMatching(q.as_concrete_TypeRef(), &mut result) };
        if status == errSecItemNotFound {
            return Ok(None);
        }
        check(status)?;
        if result.is_null() {
            return Err(Box::new(Status(status)));
        }
        // SAFETY: 查询带 kSecReturnData 且只取一条, 成功时返回的是一个 CFData, 所有权归我们 (Create 规则)。
        let data = unsafe { CFData::wrap_under_create_rule(result as CFDataRef) };
        String::from_utf8(data.bytes().to_vec())
            .map(Some)
            .map_err(|err| Box::new(err) as NativeSecretError)
    }

    fn set(&self, service: &str, user: &str, secret: &str) -> Result<(), NativeSecretError> {
        let data = CFData::from_buffer(secret.as_bytes());
        // SAFETY: kSecValueData 是框架常量。
        let value_key = unsafe { key(kSecValueData) };
        let attrs = CFDictionary::from_CFType_pairs(&[(value_key.clone(), data.as_CFType())]);
        let q = query(service, user, &[]);
        // SAFETY: 两个字典都是有效的 CFDictionary, 调用期间一直持有。
        let status = unsafe { SecItemUpdate(q.as_concrete_TypeRef(), attrs.as_concrete_TypeRef()) };
        if status != errSecItemNotFound {
            return check(status);
        }
        // SAFETY: kSecAttrAccessible 与 kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly 是框架常量。
        let (accessible, after_first_unlock) = unsafe {
            (
                key(kSecAttrAccessible),
                key(kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly),
            )
        };
        let add = query(
            service,
            user,
            &[
                (value_key, data.as_CFType()),
                (accessible, after_first_unlock.as_CFType()),
            ],
        );
        // SAFETY: add 是有效的 CFDictionary; 不要返回值, result 传空指针。
        check(unsafe { SecItemAdd(add.as_concrete_TypeRef(), std::ptr::null_mut()) })
    }

    fn delete(&self, service: &str, user: &str) -> Result<bool, NativeSecretError> {
        let q = query(service, user, &[]);
        // SAFETY: q 是有效的 CFDictionary。
        let status = unsafe { SecItemDelete(q.as_concrete_TypeRef()) };
        if status == errSecItemNotFound {
            return Ok(false);
        }
        check(status).map(|()| true)
    }
}
