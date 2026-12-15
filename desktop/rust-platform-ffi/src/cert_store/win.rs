//! Windows 证书存储: 当前用户的「个人」(MY)。私钥留在系统里 (CNG/CSP、智能卡、令牌),
//! 签名通过 NCryptSignHash 完成; 受 PIN 保护的密钥由系统弹出输入框。

use std::ffi::c_void;
use std::ptr;
use std::sync::{Mutex, PoisonError};

use windows::Win32::Security::Cryptography::{
    BCRYPT_PKCS1_PADDING_INFO, BCRYPT_SHA256_ALGORITHM, CERT_CHAIN_CONTEXT, CERT_CHAIN_PARA,
    CERT_CONTEXT, CERT_KEY_PROV_INFO_PROP_ID, CERT_KEY_SPEC, CERT_NCRYPT_KEY_SPEC,
    CERT_OPEN_STORE_FLAGS, CERT_QUERY_ENCODING_TYPE, CERT_STORE_PROV_SYSTEM_W,
    CERT_STORE_READONLY_FLAG, CERT_SYSTEM_STORE_CURRENT_USER, CERT_TRUST_IS_OFFLINE_REVOCATION,
    CERT_TRUST_REVOCATION_STATUS_UNKNOWN, CRYPT_ACQUIRE_ONLY_NCRYPT_KEY_FLAG, CertCloseStore,
    CertEnumCertificatesInStore, CertFreeCertificateChain, CertFreeCertificateContext,
    CertGetCertificateChain, CertGetCertificateContextProperty, CertOpenStore,
    CryptAcquireCertificatePrivateKey, CryptReleaseContext, HCERTSTORE,
    HCRYPTPROV_OR_NCRYPT_KEY_HANDLE, NCRYPT_FLAGS, NCRYPT_HANDLE, NCRYPT_KEY_HANDLE,
    NCRYPT_PAD_PKCS1_FLAG, NCryptFreeObject, NCryptSignHash,
};
use windows::core::{BOOL, w};

use super::{CertStoreError, Identity, KeyAlgorithm};

fn os_error(op: &'static str, err: &windows::core::Error) -> CertStoreError {
    CertStoreError::new(op, err.code().0)
}

/// 打开的证书存储, 随本值关闭。
struct Store(HCERTSTORE);

impl Store {
    fn open_my() -> Result<Self, CertStoreError> {
        let flags =
            CERT_OPEN_STORE_FLAGS(CERT_SYSTEM_STORE_CURRENT_USER | CERT_STORE_READONLY_FLAG.0);
        // SAFETY: CERT_STORE_PROV_SYSTEM_W 的参数是以 NUL 结尾的 UTF-16 存储名, `w!` 给出的是静态字符串;
        // 不传 CSP 句柄。失败时没有句柄需要释放。
        let handle = unsafe {
            CertOpenStore(
                CERT_STORE_PROV_SYSTEM_W,
                CERT_QUERY_ENCODING_TYPE(0),
                None,
                flags,
                Some(w!("MY").as_ptr().cast::<c_void>()),
            )
        }
        .map_err(|e| os_error("open certificate store", &e))?;
        Ok(Self(handle))
    }

    /// 逐张看存储里的证书。`visit` 返回 `Some` 时停下, 并把当时的证书上下文交给调用方
    /// (`Context` 负责释放); 走完返回 `None`。
    fn find<T>(&self, mut visit: impl FnMut(&Context) -> Option<T>) -> Option<(Context, T)> {
        let mut prev: *const CERT_CONTEXT = ptr::null();
        loop {
            // SAFETY: `self.0` 是打开着的存储; `prev` 是空指针或上一次本函数返回的上下文,
            // CertEnumCertificatesInStore 会释放它, 之后不再使用 `prev`。
            let cur = unsafe { CertEnumCertificatesInStore(self.0, Some(prev)) };
            if cur.is_null() {
                return None;
            }
            // 这里只借用: 下一轮把它交还给 CertEnumCertificatesInStore 释放, 所以不能让 Drop 再释放一次。
            let borrowed = std::mem::ManuallyDrop::new(Context(cur));
            if let Some(found) = visit(&borrowed) {
                // 停止枚举: 这张上下文不会再交给 CertEnumCertificatesInStore, 改由 `Context` 释放。
                return Some((std::mem::ManuallyDrop::into_inner(borrowed), found));
            }
            prev = cur;
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        // SAFETY: `self.0` 由 CertOpenStore 打开, 只在这里关闭一次; 本模块从存储取出的上下文
        // 都由 `Context` 各自释放 (存储关闭后上下文仍有效, 直到释放)。
        let _ = unsafe { CertCloseStore(Some(self.0), 0) };
    }
}

/// 一张证书的上下文 (CertEnumCertificatesInStore 给出), 随本值释放。
struct Context(*const CERT_CONTEXT);

impl Context {
    /// 证书的 DER 编码 (复制出来)。
    fn der(&self) -> Vec<u8> {
        // SAFETY: `self.0` 是有效的证书上下文 (非空), 其 pbCertEncoded 指向 cbCertEncoded 字节的编码,
        // 在上下文释放前一直有效。
        unsafe {
            let ctx = &*self.0;
            if ctx.pbCertEncoded.is_null() {
                return Vec::new();
            }
            std::slice::from_raw_parts(ctx.pbCertEncoded, ctx.cbCertEncoded as usize).to_vec()
        }
    }

    /// 证书带私钥 (有 CERT_KEY_PROV_INFO 属性; 只问大小, 不打开私钥)。
    fn has_private_key(&self) -> bool {
        let mut size = 0u32;
        // SAFETY: `self.0` 是有效的证书上下文; 不给输出缓冲区, 只写 `size`。
        unsafe {
            CertGetCertificateContextProperty(self.0, CERT_KEY_PROV_INFO_PROP_ID, None, &mut size)
        }
        .is_ok()
    }

    /// 打开私钥 (只要 CNG 句柄)。
    fn private_key(&self, algorithm: KeyAlgorithm) -> Result<SigningKey, CertStoreError> {
        let mut handle = HCRYPTPROV_OR_NCRYPT_KEY_HANDLE::default();
        let mut spec = CERT_KEY_SPEC(0);
        let mut must_free = BOOL(0);
        // SAFETY: `self.0` 是有效的证书上下文; 三个输出参数都指向本函数的局部变量。
        unsafe {
            CryptAcquireCertificatePrivateKey(
                self.0,
                CRYPT_ACQUIRE_ONLY_NCRYPT_KEY_FLAG,
                None,
                &mut handle,
                Some(&mut spec),
                Some(&mut must_free),
            )
        }
        .map_err(|e| os_error("acquire private key", &e))?;
        if spec != CERT_NCRYPT_KEY_SPEC {
            // 要了只给 CNG 句柄, 照理不会走到这里; 万一拿到的是 CSP 句柄, 按 CSP 的方式释放。
            if must_free.as_bool() {
                // SAFETY: 非 CNG 时 `handle` 是 HCRYPTPROV, 调用方负责释放 (must_free), 只释放这一次。
                let _ = unsafe { CryptReleaseContext(handle.0, 0) };
            }
            return Err(CertStoreError::new("private key is not a CNG key", 0));
        }
        Ok(SigningKey {
            handle: NCRYPT_KEY_HANDLE(handle.0),
            owned: must_free.as_bool(),
            algorithm,
            lock: Mutex::new(()),
        })
    }

    /// 按系统的信任库补全证书链 (与 Go 版 x509.Verify 在 Windows 上一样走 CertGetCertificateChain),
    /// 返回签名证书之后的证书; 链有问题 (不可信、过期…) 时为空, 不做吊销检查。
    fn chain(&self) -> Vec<Vec<u8>> {
        let para = CERT_CHAIN_PARA {
            cbSize: size_of::<CERT_CHAIN_PARA>() as u32,
            ..Default::default()
        };
        let mut chain: *mut CERT_CHAIN_CONTEXT = ptr::null_mut();
        // SAFETY: `self.0` 是有效的证书上下文; 用默认 (当前用户) 的链引擎, 附加存储是证书所在的存储
        // (与 Go 相同), `para` 与输出指针都是局部变量。
        let built = unsafe {
            CertGetCertificateChain(
                None,
                self.0,
                None,
                Some((*self.0).hCertStore),
                &para,
                0,
                None,
                &mut chain,
            )
        };
        if built.is_err() || chain.is_null() {
            return Vec::new();
        }
        let chain = ChainContext(chain);
        // SAFETY: CertGetCertificateChain 成功, `chain.0` 指向有效的链上下文; rgpChain 有 cChain 个
        // 简单链, 每个的 rgpElement 有 cElement 个元素, 元素的 pCertContext 都有效, 直到链释放。
        unsafe {
            let ctx = &*chain.0;
            let ignored = CERT_TRUST_REVOCATION_STATUS_UNKNOWN | CERT_TRUST_IS_OFFLINE_REVOCATION;
            if ctx.TrustStatus.dwErrorStatus & !ignored != 0
                || ctx.cChain == 0
                || ctx.rgpChain.is_null()
            {
                return Vec::new();
            }
            let simple = *ctx.rgpChain;
            if simple.is_null() || (*simple).rgpElement.is_null() {
                return Vec::new();
            }
            let elements =
                std::slice::from_raw_parts((*simple).rgpElement, (*simple).cElement as usize);
            elements
                .iter()
                .skip(1)
                .copied()
                .filter(|e| !e.is_null() && !(**e).pCertContext.is_null())
                .map(|e| {
                    // 借用链里的证书上下文, 由链释放。
                    let c = std::mem::ManuallyDrop::new(Context((*e).pCertContext));
                    c.der()
                })
                .collect()
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: `self.0` 是本模块独占的证书上下文 (借用的都包在 ManuallyDrop 里), 只释放这一次。
        let _ = unsafe { CertFreeCertificateContext(Some(self.0)) };
    }
}

struct ChainContext(*mut CERT_CHAIN_CONTEXT);

impl Drop for ChainContext {
    fn drop(&mut self) {
        // SAFETY: `self.0` 由 CertGetCertificateChain 给出, 只释放这一次。
        unsafe { CertFreeCertificateChain(self.0) };
    }
}

/// 列出个人证书存储里带私钥的证书 (DER)。
pub fn list() -> Result<Vec<Vec<u8>>, CertStoreError> {
    let store = Store::open_my()?;
    let mut out = Vec::new();
    let _ = store.find(|ctx| {
        if ctx.has_private_key() {
            out.push(ctx.der());
        }
        None::<()>
    });
    Ok(out)
}

/// 按调用方的挑选打开一张证书与私钥: `select` 收到每张证书的 DER, 要的那张返回私钥的算法。
/// 存储里没有时返回 `Ok(None)`。
pub fn open(
    mut select: impl FnMut(&[u8]) -> Option<KeyAlgorithm>,
) -> Result<Option<Identity>, CertStoreError> {
    let store = Store::open_my()?;
    let Some((ctx, (cert, algorithm))) = store.find(|ctx| {
        let der = ctx.der();
        select(&der).map(|alg| (der, alg))
    }) else {
        return Ok(None);
    };
    let key = ctx.private_key(algorithm)?;
    let chain = ctx.chain();
    Ok(Some(Identity { cert, chain, key }))
}

/// CNG 私钥句柄, 随本值释放。签名串行进行 (同一句柄不并发调用)。
pub struct SigningKey {
    handle: NCRYPT_KEY_HANDLE,
    /// CryptAcquireCertificatePrivateKey 要求调用方释放句柄。
    owned: bool,
    algorithm: KeyAlgorithm,
    lock: Mutex<()>,
}

impl SigningKey {
    /// 对 SHA-256 摘要签名: RSA 返回 PKCS#1 v1.5 签名, ECDSA 返回 DER 编码的 (r, s)。
    pub fn sign_digest(&self, digest: &[u8; 32]) -> Result<Vec<u8>, CertStoreError> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let padding = BCRYPT_PKCS1_PADDING_INFO {
            pszAlgId: BCRYPT_SHA256_ALGORITHM,
        };
        let (info, flags) = match self.algorithm {
            KeyAlgorithm::Rsa => (
                Some(ptr::from_ref(&padding).cast::<c_void>()),
                NCRYPT_PAD_PKCS1_FLAG,
            ),
            KeyAlgorithm::Ecdsa => (None, NCRYPT_FLAGS(0)),
        };
        let mut size = 0u32;
        // SAFETY: `self.handle` 是打开着的 CNG 私钥; `padding` 活到本函数结束, 其算法名是静态字符串;
        // 不给输出缓冲区, 只把签名长度写进 `size`。
        unsafe { NCryptSignHash(self.handle, info, digest, None, &mut size, flags) }
            .map_err(|e| os_error("NCryptSignHash", &e))?;
        let mut sig = vec![0u8; size as usize];
        // SAFETY: 同上; 输出缓冲区是 `sig`, 长度取自上一次调用, NCryptSignHash 不会写过界。
        unsafe { NCryptSignHash(self.handle, info, digest, Some(&mut sig), &mut size, flags) }
            .map_err(|e| os_error("NCryptSignHash", &e))?;
        sig.truncate(size as usize);
        match self.algorithm {
            KeyAlgorithm::Rsa => Ok(sig),
            // CNG 给出 r||s, CMS 要 DER 的 SEQUENCE { r, s }。
            KeyAlgorithm::Ecdsa => p1363_to_der(&sig).ok_or(CertStoreError::new(
                "NCryptSignHash: bad ECDSA signature",
                0,
            )),
        }
    }
}

impl Drop for SigningKey {
    fn drop(&mut self) {
        if self.owned {
            // SAFETY: `self.handle` 是 CryptAcquireCertificatePrivateKey 交给我们释放的 CNG 句柄, 只释放这一次。
            let _ = unsafe { NCryptFreeObject(NCRYPT_HANDLE(self.handle.0)) };
        }
    }
}

/// 把 IEEE P1363 格式的 ECDSA 签名 (r||s, 两半等长) 转成 DER 的 SEQUENCE { INTEGER r, INTEGER s }。
fn p1363_to_der(sig: &[u8]) -> Option<Vec<u8>> {
    if sig.is_empty() || !sig.len().is_multiple_of(2) {
        return None;
    }
    let (r, s) = sig.split_at(sig.len() / 2);
    let mut body = der_uint(r);
    body.extend(der_uint(s));
    let mut out = vec![0x30];
    push_len(&mut out, body.len());
    out.extend(body);
    Some(out)
}

/// 无符号大端整数 → DER INTEGER: 去掉多余的前导零, 最高位为 1 时补一个 0。
fn der_uint(n: &[u8]) -> Vec<u8> {
    let start = n.iter().position(|&b| b != 0).unwrap_or(n.len());
    let digits = n.get(start..).unwrap_or_default();
    let mut value = Vec::with_capacity(digits.len() + 1);
    if digits.first().is_none_or(|&b| b & 0x80 != 0) {
        value.push(0);
    }
    value.extend_from_slice(digits);
    let mut out = vec![0x02];
    push_len(&mut out, value.len());
    out.extend(value);
    out
}

fn push_len(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xFF {
        out.extend([0x81, len as u8]);
    } else {
        out.extend([0x82, (len >> 8) as u8, len as u8]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p1363_to_der_encodes_integers() {
        // r 最高位为 1 要补 0, s 的前导零去掉。
        let mut sig = vec![0x80; 32];
        sig.extend([0u8; 31]);
        sig.push(0x05);
        let der = p1363_to_der(&sig).unwrap_or_default();
        assert_eq!(&der[..4], &[0x30, 0x26, 0x02, 0x21]);
        assert_eq!(der[4], 0);
        assert_eq!(&der[37..], &[0x02, 0x01, 0x05]);
        // 全零的 s 编成 INTEGER 0。
        let der = p1363_to_der(&[1, 0]).unwrap_or_default();
        assert_eq!(der, vec![0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x00]);
        assert_eq!(p1363_to_der(&[1, 2, 3]), None);
    }

    #[test]
    fn long_form_length() {
        // P-521: 每半 66 字节, 整个 SEQUENCE 超过 127 字节要用长格式长度。
        let sig = vec![0xFF; 132];
        let der = p1363_to_der(&sig).unwrap_or_default();
        assert_eq!(&der[..3], &[0x30, 0x81, 2 * (2 + 67)]);
    }
}
