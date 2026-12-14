//! 系统证书存储里带私钥的证书 (S/MIME 发信签名用): Windows 是当前用户的「个人」存储 (CurrentUser\MY,
//! 私钥由 CNG 持有), macOS 是钥匙串里的身份 (SecIdentity)。私钥不导出, 签名交给系统完成;
//! 受 PIN 保护的密钥 (智能卡、令牌) 由系统弹出输入框。
//!
//! 只给原始数据 (证书 DER) 与签名能力, 证书的解析、筛选与指纹由调用方 (`czlmail-core` 的 smime 模块) 负责。

use std::fmt;

#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use self::win::{SigningKey, list, open};

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use self::mac::{SigningKey, list, open};

/// 私钥的签名算法, 由调用方按证书的公钥决定。摘要一律是 SHA-256。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAlgorithm {
    /// RSA PKCS#1 v1.5。
    Rsa,
    /// ECDSA。
    Ecdsa,
}

/// 打开的一张证书: 证书、证书链与私钥句柄 (随本值一起释放)。
pub struct Identity {
    /// 证书 (DER)。
    pub cert: Vec<u8>,
    /// 系统按自己的信任库补全的证书链里签名证书之后的证书 (DER, 由近到远, 可能含根);
    /// 链不可信或补不全时为空。
    pub chain: Vec<Vec<u8>>,
    pub key: SigningKey,
}

/// 系统调用失败: 哪一步、系统给的错误码 (Windows 的 HRESULT、macOS 的 OSStatus / CFError 码)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CertStoreError {
    pub op: &'static str,
    pub code: i32,
}

impl CertStoreError {
    pub(crate) fn new(op: &'static str, code: i32) -> Self {
        Self { op, code }
    }
}

impl fmt::Display for CertStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: 0x{:08X}", self.op, self.code as u32)
    }
}

impl std::error::Error for CertStoreError {}
