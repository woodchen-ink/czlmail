//! iOS / Android 的密钥库。
//!
//! Go 版在 iOS 上直接调 Security 框架, Android 上交给原生壳 (Android Keystore 加密存放)。
//! Rust 版的原生壳接口还没有定: 在那之前一律报"不可用", 绝不退回到写文件。

use std::fmt;

use super::KeychainError;

#[derive(Debug)]
struct NativeStoreMissing;

impl fmt::Display for NativeStoreMissing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("2020 native secret store not registered")
    }
}

impl std::error::Error for NativeStoreMissing {}

pub(super) fn get(_service: &str, _user: &str) -> Result<String, KeychainError> {
    Err(KeychainError::Read(Box::new(NativeStoreMissing)))
}

pub(super) fn set(_service: &str, _user: &str, _secret: &str) -> Result<(), KeychainError> {
    Err(KeychainError::Write(Box::new(NativeStoreMissing)))
}

pub(super) fn delete(_service: &str, _user: &str) -> Result<(), KeychainError> {
    Err(KeychainError::Delete(Box::new(NativeStoreMissing)))
}
