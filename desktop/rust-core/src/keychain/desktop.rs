//! 桌面各平台的原生密钥库, 条目格式与 go-keyring (Go 版) 相同:
//!
//! - Windows: 凭据管理器的普通凭据, 目标名 `<服务>:<用户>`, 用户名字段为用户, 内容是 UTF-8 原文
//!   (不是 UTF-16), 只存本机 (`CRED_PERSIST_LOCAL_MACHINE`)。
//! - macOS: 登录钥匙串的通用密码, service / account 即服务与用户, 内容用 go-keyring 的 base64 编码。
//! - Linux 等: Secret Service, 属性 `service` 与 `username`, 内容是原文。
//!
//! 每次调用现建存储对象, 与 go-keyring 每次现连相同: 密钥库服务 (如 Secret Service) 晚于程序启动时不会一直不可用。
//! 调用会阻塞 (系统调用或 D-Bus 往返), 异步代码里经 `spawn_blocking` 调。

#[cfg(not(target_os = "macos"))]
use std::collections::HashMap;
use std::sync::Arc;

use keyring_core::{CredentialStore, Entry, Error};

use super::KeychainError;
use super::error::Cause;

pub(super) fn get(service: &str, user: &str) -> Result<String, KeychainError> {
    let secret = entry(service, user)
        .and_then(|e| e.get_secret())
        .map_err(|err| not_found_or(err, KeychainError::Read))?;
    decode(secret).ok_or_else(|| KeychainError::Read("stored secret is not valid text".into()))
}

pub(super) fn set(service: &str, user: &str, secret: &str) -> Result<(), KeychainError> {
    write_once(service, user, secret)?;
    // 读回核对, 见 [`SETTLE_DELAYS`]。
    #[cfg(windows)]
    for delay in SETTLE_DELAYS {
        std::thread::sleep(delay);
        if get(service, user).is_ok_and(|v| v == secret) {
            return Ok(());
        }
        write_once(service, user, secret)?;
    }
    Ok(())
}

fn write_once(service: &str, user: &str, secret: &str) -> Result<(), KeychainError> {
    let entry = entry(service, user).map_err(|err| KeychainError::Write(Box::new(err)))?;
    entry
        .set_secret(&encode(secret))
        .map_err(|err| KeychainError::Write(Box::new(err)))?;
    #[cfg(windows)]
    {
        // 显式给了目标名的凭据, 新建时用户名字段为空; go-keyring 会写上用户。只是显示用, 写不上不算失败。
        if let Err(err) = entry.update_attributes(&HashMap::from([("username", user)])) {
            tracing::warn!(%err, "set keychain entry user name");
        }
    }
    Ok(())
}

pub(super) fn delete(service: &str, user: &str) -> Result<(), KeychainError> {
    let res = delete_once(service, user);
    // 删掉之后过一会儿还在 (见 [`SETTLE_DELAYS`]) 就再删一次: 退出登录、移除登录后密码不能「复活」。
    #[cfg(windows)]
    if matches!(res, Ok(()) | Err(KeychainError::NotFound)) {
        for delay in SETTLE_DELAYS {
            std::thread::sleep(delay);
            if matches!(get(service, user), Err(KeychainError::NotFound)) {
                continue;
            }
            match delete_once(service, user) {
                Ok(()) | Err(KeychainError::NotFound) => {}
                Err(err) => return Err(err),
            }
        }
    }
    res
}

fn delete_once(service: &str, user: &str) -> Result<(), KeychainError> {
    entry(service, user)
        .and_then(|e| e.delete_credential())
        .map_err(|err| not_found_or(err, KeychainError::Delete))
}

/// Windows 凭据管理器在多线程下不是严格按调用顺序生效的: 实测一条线程写入、另一条线程随后删除 (返回成功),
/// 第三条线程再读, 每几十次就有一次还读得到, 或者先读不到、过一百毫秒又读到了 —— 删除前的那次写入晚到了。
/// 本程序的读写都在阻塞线程池上, 正好是这种用法: 退出登录后密码又出现、刚存的同步密钥读不到。
/// 写入与删除后按这些间隔读回核对, 不对就再做一次。只在写入、删除时多花几百毫秒, 读不受影响。
#[cfg(windows)]
const SETTLE_DELAYS: [std::time::Duration; 3] = [
    std::time::Duration::from_millis(20),
    std::time::Duration::from_millis(80),
    std::time::Duration::from_millis(200),
];

fn not_found_or(err: Error, wrap: fn(Cause) -> KeychainError) -> KeychainError {
    match err {
        Error::NoEntry => KeychainError::NotFound,
        other => wrap(Box::new(other)),
    }
}

#[cfg(windows)]
fn entry(service: &str, user: &str) -> Result<Entry, Error> {
    let store: Arc<CredentialStore> = windows_native_keyring_store::Store::new()?;
    let target = format!("{service}:{user}");
    let modifiers = HashMap::from([("target", target.as_str()), ("persistence", "Local")]);
    Entry::new_in_store_with_modifiers(&store, service, user, &modifiers)
}

#[cfg(target_os = "macos")]
fn entry(service: &str, user: &str) -> Result<Entry, Error> {
    let store: Arc<CredentialStore> = apple_native_keyring_store::keychain::Store::new()?;
    Entry::new_in_store(&store, service, user)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn entry(service: &str, user: &str) -> Result<Entry, Error> {
    let store: Arc<CredentialStore> = zbus_secret_service_keyring_store::Store::new()?;
    let label = format!("Password for '{user}' on '{service}'");
    let modifiers = HashMap::from([("label", label.as_str())]);
    Entry::new_in_store_with_modifiers(&store, service, user, &modifiers)
}

#[cfg(target_os = "macos")]
fn encode(secret: &str) -> Vec<u8> {
    super::go_keyring::encode(secret).into_bytes()
}

#[cfg(not(target_os = "macos"))]
fn encode(secret: &str) -> Vec<u8> {
    secret.as_bytes().to_vec()
}

#[cfg(target_os = "macos")]
fn decode(stored: Vec<u8>) -> Option<String> {
    super::go_keyring::decode(&stored)
}

#[cfg(not(target_os = "macos"))]
fn decode(stored: Vec<u8>) -> Option<String> {
    String::from_utf8(stored).ok()
}
