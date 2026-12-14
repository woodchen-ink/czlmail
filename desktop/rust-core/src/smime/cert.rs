//! 证书的整理与检查: 指纹、邮箱地址、能否签名、给界面的列表项、补全证书链。

use std::sync::OnceLock;

use jiff::Timestamp;
use rustls_pki_types::{CertificateDer, TrustAnchor, UnixTime};
use serde::Serialize;
use sha1::{Digest, Sha1};
use x509_parser::prelude::{FromDer, GeneralName, X509Certificate, X509Name};

use super::{KeySigner, SmimeError, cms};

/// 邮件保护 (id-kp-emailProtection) 的 OID 内容。
pub(super) const OID_EMAIL_PROTECTION: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 3, 4];

/// 证书存储里一张带私钥的证书, 给界面列表用。JSON 与 Go 的 `smime.Certificate` 相同。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Certificate {
    /// 证书 DER 的 SHA-1 (十六进制大写), 与 Windows 证书管理器里的「指纹」一致。
    pub thumbprint: String,
    pub subject: String,
    pub issuer: String,
    pub emails: Vec<String>,
    #[serde(serialize_with = "crate::go_time::serialize")]
    pub not_before: Option<Timestamp>,
    #[serde(serialize_with = "crate::go_time::serialize")]
    pub not_after: Option<Timestamp>,
    /// 非空时证书不能用来签名 (过期、不能签邮件…), 值是错误码。
    pub problem: String,
}

/// 证书不能签名的原因, 码与前端 ERROR_MESSAGES 对应。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    NotYetValid,
    Expired,
    /// 密钥用途不含数字签名, 或扩展用途不含邮件保护。
    Usage,
    /// 证书上没有发件地址。
    Address,
}

impl Problem {
    pub fn code(self) -> u16 {
        match self {
            Self::NotYetValid => 2401,
            Self::Expired => 2402,
            Self::Usage => 2403,
            Self::Address => 2404,
        }
    }
}

/// 一张能签名的证书: 证书 (DER)、随签名附上的证书链与私钥。私钥句柄随 `Signer` 一起释放。
pub struct Signer {
    pub cert: Vec<u8>,
    pub chain: Vec<Vec<u8>>,
    pub key: Box<dyn KeySigner>,
}

impl Signer {
    /// 用这张证书给 `content` 签名, 签名时间取现在。可直接交给 [`super::sign_message`]。
    pub fn sign(&self, content: &[u8]) -> Result<Vec<u8>, SmimeError> {
        cms::sign_detached(
            content,
            &*self.key,
            &self.cert,
            &self.chain,
            Timestamp::now(),
        )
    }
}

/// 计算证书指纹。
pub fn thumbprint(der: &[u8]) -> String {
    Sha1::digest(der)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect()
}

pub(super) fn parse(der: &[u8]) -> Option<X509Certificate<'_>> {
    match X509Certificate::from_der(der) {
        Ok(([], c)) => Some(c),
        _ => None,
    }
}

/// 证书上的邮箱地址: SAN 里的 rfc822Name, 没有时取主题里的 E= 。
pub(super) fn emails(c: &X509Certificate<'_>) -> Vec<String> {
    fn add(out: &mut Vec<String>, s: &str) {
        let s = s.trim();
        if !s.is_empty() && !out.iter().any(|seen| seen.eq_ignore_ascii_case(s)) {
            out.push(s.to_owned());
        }
    }
    let mut out = Vec::new();
    if let Ok(Some(san)) = c.subject_alternative_name() {
        for name in &san.value.general_names {
            if let GeneralName::RFC822Name(v) = name {
                add(&mut out, v);
            }
        }
    }
    if out.is_empty() {
        for attr in c.subject().iter_email() {
            if let Ok(v) = attr.as_str() {
                add(&mut out, v);
            }
        }
    }
    out
}

fn not_before(c: &X509Certificate<'_>) -> Option<Timestamp> {
    Timestamp::from_second(c.validity().not_before.timestamp()).ok()
}

fn not_after(c: &X509Certificate<'_>) -> Option<Timestamp> {
    Timestamp::from_second(c.validity().not_after.timestamp()).ok()
}

pub(super) fn expired(c: &X509Certificate<'_>, now: Timestamp) -> bool {
    now.as_second() > c.validity().not_after.timestamp()
}

/// 判断证书此刻能否为 `from` 签名; 能用时为 `None`。`from` 为空时不查地址。
pub(super) fn usable(c: &X509Certificate<'_>, from: &str, now: Timestamp) -> Option<Problem> {
    let now = now.as_second();
    let validity = c.validity();
    if now < validity.not_before.timestamp() {
        return Some(Problem::NotYetValid);
    }
    if now > validity.not_after.timestamp() {
        return Some(Problem::Expired);
    }
    match c.key_usage() {
        Ok(Some(u))
            if u.value.flags != 0 && !u.value.digital_signature() && !u.value.non_repudiation() =>
        {
            return Some(Problem::Usage);
        }
        Err(_) => return Some(Problem::Usage),
        _ => {}
    }
    match c.extended_key_usage() {
        Ok(Some(u)) if !u.value.email_protection && !u.value.any => return Some(Problem::Usage),
        Err(_) => return Some(Problem::Usage),
        _ => {}
    }
    if !from.is_empty()
        && !emails(c)
            .iter()
            .any(|e| crate::gostrings::equal_fold(e, from))
    {
        return Some(Problem::Address);
    }
    None
}

/// 判断证书 (DER) 此刻能否为 `from` 签名。`from` 为空时不查地址; 读不出的证书算用途不对。
pub fn check_usable(der: &[u8], from: &str, now: Timestamp) -> Result<(), SmimeError> {
    let problem = match parse(der) {
        Some(c) => usable(&c, from, now),
        None => Some(Problem::Usage),
    };
    match problem {
        Some(p) => Err(SmimeError::Unusable(p)),
        None => Ok(()),
    }
}

/// 把证书整理成界面列表的一项。
pub(super) fn describe(c: &X509Certificate<'_>, der: &[u8], now: Timestamp) -> Certificate {
    Certificate {
        thumbprint: thumbprint(der),
        subject: display_name(c.subject()),
        issuer: display_name(c.issuer()),
        emails: emails(c),
        not_before: not_before(c),
        not_after: not_after(c),
        problem: usable(c, "", now)
            .map(|p| p.code().to_string())
            .unwrap_or_default(),
    }
}

/// 把证书 (DER) 整理成界面列表的一项; 读不出时返回 `None`。
pub fn describe_der(der: &[u8], now: Timestamp) -> Option<Certificate> {
    parse(der).map(|c| describe(&c, der, now))
}

fn display_name(name: &X509Name<'_>) -> String {
    if let Some(cn) = name
        .iter_common_name()
        .find_map(|a| a.as_str().ok())
        .filter(|s| !s.is_empty())
    {
        return cn.to_owned();
    }
    name.iter_organization()
        .filter_map(|a| a.as_str().ok())
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn self_signed(c: &X509Certificate<'_>) -> bool {
    c.issuer().as_raw() == c.subject().as_raw()
}

/// 系统信任的根证书 (Windows 证书存储、macOS 钥匙串、其它系统的 CA 文件), 只读一次。
/// 读不到时是空表, 签名一律算不可信, 不报错。
pub(super) fn system_anchors() -> &'static [TrustAnchor<'static>] {
    static ANCHORS: OnceLock<Vec<TrustAnchor<'static>>> = OnceLock::new();
    ANCHORS.get_or_init(|| {
        let loaded = rustls_native_certs::load_native_certs();
        for err in &loaded.errors {
            tracing::warn!(error = %err, "load system root certificates");
        }
        loaded
            .certs
            .iter()
            .filter_map(|c| {
                webpki::anchor_from_trusted_cert(c)
                    .ok()
                    .map(|a| a.to_owned())
            })
            .collect()
    })
}

/// 核对证书链: `leaf` 经 `intermediates` 连到 `anchors` 里的一个根, 此刻有效, 用途允许邮件保护。
/// 成功时返回路径上的中间证书 (DER, 由近到远)。
pub(super) fn verify_chain(
    leaf: &[u8],
    intermediates: &[CertificateDer<'_>],
    now: Timestamp,
    anchors: &[TrustAnchor<'_>],
) -> Result<Vec<Vec<u8>>, webpki::Error> {
    let leaf = CertificateDer::from(leaf);
    let cert = webpki::EndEntityCert::try_from(&leaf)?;
    let secs = u64::try_from(now.as_second()).unwrap_or(0);
    let time = UnixTime::since_unix_epoch(std::time::Duration::from_secs(secs));
    let path = cert.verify_for_usage(
        webpki::ALL_VERIFICATION_ALGS,
        anchors,
        intermediates,
        time,
        webpki::KeyUsage::required_if_present(OID_EMAIL_PROTECTION),
        None,
        None,
    )?;
    Ok(path
        .intermediate_certificates()
        .map(|c| c.der().to_vec())
        .collect())
}

/// 用系统的信任库补全证书链, 返回签名证书之后要附上的证书 (不含自签名的根)。
/// 补不全时返回 `None`: 收件人多半自己有中间证书, 签名照样有效。
pub(super) fn chain_for(leaf: &[u8], issuers: &[Vec<u8>]) -> Option<Vec<Vec<u8>>> {
    chain_with(leaf, issuers, Timestamp::now(), system_anchors())
}

fn chain_with(
    leaf: &[u8],
    issuers: &[Vec<u8>],
    now: Timestamp,
    anchors: &[TrustAnchor<'_>],
) -> Option<Vec<Vec<u8>>> {
    let pool: Vec<CertificateDer<'_>> = issuers
        .iter()
        .map(|c| CertificateDer::from(c.as_slice()))
        .collect();
    let path = verify_chain(leaf, &pool, now, anchors).ok()?;
    Some(
        path.into_iter()
            .filter(|der| parse(der).is_some_and(|c| !self_signed(&c)))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smime::testkit::{self, Kind, NOW};

    /// Go 的 TestCheckUsable。
    #[test]
    fn check_usable_problems() {
        let now = NOW;
        let ok = testkit::self_signed(
            Kind::Rsa,
            "Martin@Example.cz",
            vec![rcgen::ExtendedKeyUsagePurpose::EmailProtection],
        );
        assert!(check_usable(&ok.leaf, "martin@example.cz", now).is_ok());
        assert!(matches!(
            check_usable(&ok.leaf, "jiny@example.cz", now),
            Err(SmimeError::Unusable(Problem::Address))
        ));
        assert!(matches!(
            check_usable(&ok.leaf, "", testkit::AFTER),
            Err(SmimeError::Unusable(Problem::Expired))
        ));
        assert!(matches!(
            check_usable(&ok.leaf, "", testkit::BEFORE),
            Err(SmimeError::Unusable(Problem::NotYetValid))
        ));
        let server = testkit::self_signed(
            Kind::Rsa,
            "martin@example.cz",
            vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth],
        );
        assert!(matches!(
            check_usable(&server.leaf, "", now),
            Err(SmimeError::Unusable(Problem::Usage))
        ));
        // 只有签发证书用途的密钥也不能签邮件。
        let cert_sign = testkit::chain_with(
            Kind::P256,
            "martin@example.cz",
            vec![],
            vec![rcgen::KeyUsagePurpose::KeyCertSign],
        );
        assert!(matches!(
            check_usable(&cert_sign.leaf, "", now),
            Err(SmimeError::Unusable(Problem::Usage))
        ));
    }

    #[test]
    fn describe_certificate() {
        let chain = testkit::chain(Kind::P256, "martin@example.cz");
        let c = describe_der(&chain.leaf, NOW).expect("describe");
        assert_eq!(c.subject, "Signer");
        assert_eq!(c.issuer, "Test Root");
        assert_eq!(c.emails, vec!["martin@example.cz"]);
        assert_eq!(c.problem, "");
        assert_eq!(c.thumbprint, thumbprint(&chain.leaf));
        assert_eq!(c.thumbprint.len(), 40);
        let v = serde_json::to_value(&c).expect("json");
        assert_eq!(v["notAfter"], "2040-01-01T00:00:00Z");
        assert_eq!(v["notBefore"], "2020-01-01T00:00:00Z");

        let expired = describe_der(&chain.leaf, testkit::AFTER).expect("describe");
        assert_eq!(expired.problem, "2402");
    }

    #[test]
    fn chain_skips_self_signed_root() {
        let chain = testkit::chain(Kind::P256, "martin@example.cz");
        let anchor = CertificateDer::from(chain.ca.as_slice());
        let anchors = [webpki::anchor_from_trusted_cert(&anchor)
            .expect("anchor")
            .to_owned()];
        // 根直接签发签名证书: 路径上没有中间证书, 自签名的根不附。
        let got = chain_with(&chain.leaf, std::slice::from_ref(&chain.ca), NOW, &anchors);
        assert_eq!(got, Some(vec![]));
        // 信任库里没有这个根: 补不全。
        assert_eq!(
            chain_with(&chain.leaf, std::slice::from_ref(&chain.ca), NOW, &[]),
            None
        );
    }
}
