//! 测试用的证书与密钥 (rcgen 生成)。时间固定: 证书 2020-01-01 至 2040-01-01 有效, 测试时刻 2030-01-01。

use jiff::Timestamp;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, SanType, SerialNumber, date_time_ymd,
};

use super::SoftwareKey;

/// 2030-01-01
pub(super) const NOW: Timestamp = Timestamp::constant(1_893_456_000, 0);
/// 2041-01-01, 证书已过期。
pub(super) const AFTER: Timestamp = Timestamp::constant(2_240_611_200, 0);
/// 2019-01-01, 证书还没生效。
pub(super) const BEFORE: Timestamp = Timestamp::constant(1_546_300_800, 0);

/// Go 测试里的 `sample`: multipart/mixed 套 alternative, 8 位文本、二进制附件与 base64 图片。
/// 字节串里的续行会吃掉下一行开头的空白, 所以折行的 ` boundary` 写成 `\x20boundary`。
pub(super) const SAMPLE: &[u8] = b"From: =?utf-8?q?Martin_Kube=C4=8Dka?= <martin@example.cz>\n\
To: b@example.cz\n\
Subject: Zkou\xc5\xa1ka\n\
Message-ID: <x@example.cz>\n\
MIME-Version: 1.0\n\
Content-Type: multipart/mixed;\n\
\x20boundary=\"outer\"\n\
\n\
preamble\n\
--outer\n\
Content-Type: multipart/alternative; boundary=\"alt\"\n\
\n\
--alt\n\
Content-Type: text/plain; charset=utf-8\n\
Content-Transfer-Encoding: 8bit\n\
\n\
P\xc5\x99\xc3\xadli\xc5\xa1 \xc5\xbelu\xc5\xa5ou\xc4\x8dk\xc3\xbd k\xc5\xaf\xc5\x88   \n\
druh\xc3\xbd \xc5\x99\xc3\xa1dek\n\
--alt\n\
Content-Type: text/html; charset=utf-8\n\
\n\
<p>Ahoj</p>\n\
--alt--\n\
--outer\n\
Content-Type: application/octet-stream; name=\"a.bin\"\n\
Content-Disposition: attachment; filename=\"a.bin\"\n\
\n\
\x01\x02\xff binary\n\
--outer\n\
Content-Type: image/png; name=\"b.png\"\n\
Content-Transfer-Encoding: base64\n\
\n\
iVBORw0KGgo=\n\
--outer--\n\
epilogue\n";

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Rsa,
    P256,
    P384,
}

/// 根证书 (DER)、签名证书 (DER) 与签名证书的 PKCS#8 私钥。
pub(super) struct Chain {
    pub ca: Vec<u8>,
    pub leaf: Vec<u8>,
    pub key: Vec<u8>,
}

impl Chain {
    pub fn software_key(&self) -> SoftwareKey {
        SoftwareKey::from_pkcs8_der(&self.key).expect("software key")
    }
}

fn key_pair(kind: Kind) -> KeyPair {
    let alg = match kind {
        Kind::Rsa => &rcgen::PKCS_RSA_SHA256,
        Kind::P256 => &rcgen::PKCS_ECDSA_P256_SHA256,
        Kind::P384 => &rcgen::PKCS_ECDSA_P384_SHA384,
    };
    KeyPair::generate_for(alg).expect("key pair")
}

fn leaf_params(
    email: Option<&str>,
    eku: Vec<ExtendedKeyUsagePurpose>,
    usage: Vec<KeyUsagePurpose>,
) -> CertificateParams {
    let mut p = CertificateParams::new(Vec::<String>::new()).expect("params");
    p.distinguished_name.push(DnType::CommonName, "Signer");
    p.serial_number = Some(SerialNumber::from(77u64));
    p.key_usages = usage;
    p.extended_key_usages = eku;
    if let Some(email) = email {
        p.subject_alt_names = vec![SanType::Rfc822Name(email.try_into().expect("email"))];
    }
    p.not_before = date_time_ymd(2020, 1, 1);
    p.not_after = date_time_ymd(2040, 1, 1);
    p
}

/// 根 → 签名证书 (数字签名, 邮件保护, 地址 `email`)。
pub(super) fn chain(kind: Kind, email: &str) -> Chain {
    chain_with(
        kind,
        email,
        vec![ExtendedKeyUsagePurpose::EmailProtection],
        vec![KeyUsagePurpose::DigitalSignature],
    )
}

pub(super) fn chain_with(
    kind: Kind,
    email: &str,
    eku: Vec<ExtendedKeyUsagePurpose>,
    usage: Vec<KeyUsagePurpose>,
) -> Chain {
    let ca_key = key_pair(Kind::P256);
    let mut ca = CertificateParams::new(Vec::<String>::new()).expect("params");
    ca.distinguished_name.push(DnType::CommonName, "Test Root");
    ca.serial_number = Some(SerialNumber::from(1u64));
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    ca.not_before = date_time_ymd(2020, 1, 1);
    ca.not_after = date_time_ymd(2040, 1, 1);
    let ca_cert = ca.self_signed(&ca_key).expect("ca cert");
    let key = key_pair(kind);
    let issuer = Issuer::from_params(&ca, &ca_key);
    let leaf = leaf_params(Some(email), eku, usage)
        .signed_by(&key, &issuer)
        .expect("leaf cert");
    Chain {
        ca: ca_cert.der().to_vec(),
        leaf: leaf.der().to_vec(),
        key: key.serialize_der(),
    }
}

/// 自签名的签名证书 (Go 测试里的 `testCert`): 数字签名 + 不可否认, 扩展用途 `eku`。`ca` 同 `leaf`。
pub(super) fn self_signed(kind: Kind, email: &str, eku: Vec<ExtendedKeyUsagePurpose>) -> Chain {
    let key = key_pair(kind);
    let mut p = leaf_params(
        Some(email),
        eku,
        vec![
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::ContentCommitment,
        ],
    );
    p.distinguished_name = rcgen::DistinguishedName::new();
    p.distinguished_name.push(DnType::CommonName, "Test Signer");
    p.distinguished_name.push(DnType::OrganizationName, "CZL");
    p.serial_number = Some(SerialNumber::from(424_242u64));
    let c = p.self_signed(&key).expect("self-signed");
    Chain {
        ca: c.der().to_vec(),
        leaf: c.der().to_vec(),
        key: key.serialize_der(),
    }
}

/// 只有名字、没有邮箱地址的自签名证书。
pub(super) fn without_email(kind: Kind) -> Chain {
    let key = key_pair(kind);
    let mut p = leaf_params(
        None,
        vec![ExtendedKeyUsagePurpose::EmailProtection],
        vec![KeyUsagePurpose::DigitalSignature],
    );
    p.distinguished_name = rcgen::DistinguishedName::new();
    p.distinguished_name.push(DnType::CommonName, "No Mail");
    p.serial_number = Some(SerialNumber::from(9u64));
    let c = p.self_signed(&key).expect("self-signed");
    Chain {
        ca: c.der().to_vec(),
        leaf: c.der().to_vec(),
        key: key.serialize_der(),
    }
}

/// 打成 .p12 (PBES2 / AES, 与 Go 测试的 pkcs12.Modern 相当)。
pub(super) fn pkcs12(key: &[u8], leaf: &[u8], cas: &[&[u8]], password: &str) -> Vec<u8> {
    let mut certs = vec![p12_keystore::Certificate::from_der(leaf).expect("leaf")];
    for c in cas {
        certs.push(p12_keystore::Certificate::from_der(c).expect("ca"));
    }
    let chain = p12_keystore::PrivateKeyChain::new(
        b"key-1".to_vec(),
        p12_keystore::PrivateKey::from_der(key).expect("pkcs8"),
        certs,
    );
    let mut ks = p12_keystore::KeyStore::new();
    ks.add_entry(
        "signer",
        p12_keystore::KeyStoreEntry::PrivateKeyChain(chain),
    );
    ks.writer(password).write().expect("write p12")
}
