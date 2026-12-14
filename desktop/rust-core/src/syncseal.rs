//! 用同步口令加密要经网盘跨设备同步的机密 (附加登录的应用专用密码)。
//!
//! 口令经 Argon2id 推导出 256 位密钥, 每条机密用 AES-256-GCM 单独加密, 附加数据是这条机密的同步键:
//! 能改网盘文件的人 (服务器管理员、拿到主账号的人) 不能把一条密文挪到另一个登录名下。
//! 网盘里只存盐、推导参数与一段校验密文, 口令与密钥都不离开设备。
//!
//! 格式与 Go 版逐字节相同 (两台设备一台 Go 版一台 Rust 版要能互相解开): 参数 JSON 字段名、
//! base64 标准编码 (带填充)、密文为 `base64(12 字节随机数 || 密文 || 16 字节标签)`。

mod error;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::Argon2;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;

use crate::gojson::null_as_default;

pub use error::SyncsealError;

/// 同步口令的最短长度 (字符数)。
pub const MIN_PASSPHRASE: usize = 8;

const KDF_ARGON2ID: &str = "argon2id";
// 推导参数取 RFC 9106 的第二推荐档 (64 MiB, 3 轮), 手机上一次推导也在一秒左右。
const DEFAULT_TIME: u32 = 3;
const DEFAULT_MEMORY: u32 = 64 * 1024;
const DEFAULT_THREADS: u8 = 4;
/// 校验密文的明文: 用来判断输入的口令对不对, 不必解开任何一条真正的机密。
const CHECK_TEXT: &str = "czlmail sync passphrase check";
const CHECK_AAD: &str = "check";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;

/// 推导密钥用的参数, 与校验密文一起存在网盘文件里。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Params {
    #[serde(default, deserialize_with = "null_as_default")]
    pub kdf: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub salt: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub time: u32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub memory: u32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub threads: u8,
    /// 用这组参数推导出的密钥加密 [`CHECK_TEXT`] 的结果。
    #[serde(default, deserialize_with = "null_as_default")]
    pub check: String,
}

impl Params {
    /// 两组参数是否推导同一个密钥 (盐与参数都相同)。口令在别的设备上改过之后盐会变。
    pub fn same_key(&self, other: &Params) -> bool {
        self.kdf == other.kdf
            && self.salt == other.salt
            && self.time == other.time
            && self.memory == other.memory
            && self.threads == other.threads
    }

    /// 参数可用时返回解码后的盐。
    /// 上限防止被改坏的文件让设备推导时耗尽内存或卡住。
    fn valid_salt(&self) -> Option<Vec<u8>> {
        let salt = STANDARD.decode(&self.salt).ok()?;
        let ok = salt.len() >= SALT_LEN
            && self.kdf == KDF_ARGON2ID
            && (1..=10).contains(&self.time)
            && (8 * 1024..=256 * 1024).contains(&self.memory)
            && (1..=16).contains(&self.threads);
        ok.then_some(salt)
    }
}

/// 由同步口令推导出的 AES-256 密钥。
#[derive(Clone, PartialEq, Eq)]
pub struct SealKey([u8; KEY_LEN]);

impl SealKey {
    /// 从存在本机密钥库里的原始字节还原; 长度不是 32 字节时为 `None`。
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        <[u8; KEY_LEN]>::try_from(bytes).ok().map(Self)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// 不把密钥打进日志。
impl std::fmt::Debug for SealKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SealKey(..)")
    }
}

/// 用新的随机盐为口令生成参数与密钥。
pub fn new(passphrase: &str) -> Result<(Params, SealKey), SyncsealError> {
    if passphrase.chars().count() < MIN_PASSPHRASE {
        return Err(SyncsealError::ShortPassphrase);
    }
    let mut salt = [0u8; SALT_LEN];
    getrandom::fill(&mut salt).map_err(SyncsealError::Random)?;
    let mut params = Params {
        kdf: KDF_ARGON2ID.to_owned(),
        salt: STANDARD.encode(salt),
        time: DEFAULT_TIME,
        memory: DEFAULT_MEMORY,
        threads: DEFAULT_THREADS,
        check: String::new(),
    };
    let key = derive(passphrase, &salt, &params)?;
    params.check = seal(&key, CHECK_AAD, CHECK_TEXT)?;
    Ok((params, key))
}

/// 用已有的参数推导密钥并核对口令。
pub fn unlock(passphrase: &str, params: &Params) -> Result<SealKey, SyncsealError> {
    let salt = params.valid_salt().ok_or(SyncsealError::BadParams)?;
    let key = derive(passphrase, &salt, params)?;
    if !verify(&key, params) {
        return Err(SyncsealError::WrongPassphrase);
    }
    Ok(key)
}

/// 报告密钥是否是这组参数对应的密钥。
pub fn verify(key: &SealKey, params: &Params) -> bool {
    open(key, CHECK_AAD, &params.check)
        .is_ok_and(|got| bool::from(got.as_bytes().ct_eq(CHECK_TEXT.as_bytes())))
}

fn derive(passphrase: &str, salt: &[u8], params: &Params) -> Result<SealKey, SyncsealError> {
    let argon_params = argon2::Params::new(
        params.memory,
        params.time,
        u32::from(params.threads),
        Some(KEY_LEN),
    )
    .map_err(SyncsealError::Kdf)?;
    let argon = Argon2::new(
        argon2::Algorithm::Argon2id,
        argon2::Version::V0x13,
        argon_params,
    );
    let mut key = [0u8; KEY_LEN];
    argon
        .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .map_err(SyncsealError::Kdf)?;
    Ok(SealKey(key))
}

/// 加密 `plaintext`, 结果是 `base64(随机数 || 密文)`。`aad` 是这条机密的归属 (同步键), 解密时必须一致。
pub fn seal(key: &SealKey, aad: &str, plaintext: &str) -> Result<String, SyncsealError> {
    let cipher = Aes256Gcm::new(&key.0.into());
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce).map_err(SyncsealError::Random)?;
    let sealed = cipher
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: plaintext.as_bytes(),
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| SyncsealError::Encrypt)?;
    let mut out = Vec::with_capacity(NONCE_LEN + sealed.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(STANDARD.encode(out))
}

/// 解开 [`seal`] 的结果; 密钥不对、密文被改或 `aad` 对不上时报错。
pub fn open(key: &SealKey, aad: &str, sealed: &str) -> Result<String, SyncsealError> {
    let raw = STANDARD
        .decode(sealed)
        .map_err(|_| SyncsealError::Decrypt)?;
    let (nonce, body) = raw
        .split_first_chunk::<NONCE_LEN>()
        .ok_or(SyncsealError::Decrypt)?;
    let cipher = Aes256Gcm::new(&key.0.into());
    let plain = cipher
        .decrypt(
            &Nonce::from(*nonce),
            Payload {
                msg: body,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| SyncsealError::Decrypt)?;
    String::from_utf8(plain).map_err(|_| SyncsealError::Decrypt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let (params, key) = new("correct horse").unwrap();
        let again = unlock("correct horse", &params).unwrap();
        assert_eq!(again, key, "unlock derived a different key");
        let sealed = seal(&key, "a#@user", "app-password").unwrap();
        assert_eq!(open(&again, "a#@user", &sealed).unwrap(), "app-password");
        // 挪到别的同步键名下解不开。
        assert!(open(&key, "b#@user", &sealed).is_err());
    }

    #[test]
    fn wrong_passphrase() {
        let (params, _) = new("correct horse").unwrap();
        let err = unlock("wrong horse!", &params).unwrap_err();
        assert!(matches!(err, SyncsealError::WrongPassphrase), "{err:?}");
        assert_eq!(err.code(), 2185);
    }

    #[test]
    fn short_passphrase() {
        let err = new("short").unwrap_err();
        assert!(matches!(err, SyncsealError::ShortPassphrase), "{err:?}");
        assert_eq!(
            crate::AppError::from(err).to_string(),
            "2186 the sync passphrase must be at least 8 characters"
        );
        // 按字符计, 不按字节: 8 个汉字够长。
        assert!(new("八个汉字的同步口令").is_ok());
    }

    #[test]
    fn rejects_damaged_params() {
        let (mut params, _) = new("correct horse").unwrap();
        params.memory = 1 << 30;
        let err = unlock("correct horse", &params).unwrap_err();
        assert!(matches!(err, SyncsealError::BadParams), "{err:?}");
    }

    #[test]
    fn same_key() {
        let (a, _) = new("correct horse").unwrap();
        let (b, _) = new("correct horse").unwrap();
        assert!(!a.same_key(&b), "two salts compared equal");
        let c = Params {
            check: "x".to_owned(),
            ..a.clone()
        };
        assert!(a.same_key(&c), "check text should not matter");
    }

    /// Go 版 (golang.org/x/crypto/argon2 + crypto/cipher) 生成的参数、密钥与密文:
    /// Rust 版推导出同一个密钥, 解得开 Go 的校验密文与机密; 反过来 Rust 的密文 Go 也按同一格式解。
    #[test]
    fn go_vectors() {
        let vectors = [
            (
                r#"{"kdf":"argon2id","salt":"Y3psbWFpbC1zYWx0LTAxNg==","time":3,"memory":65536,"threads":4,"check":"UZgKx7XCOFcVy7YCsZ4pZIqLq8qtdWMiFFLqZ2Z+Zplo4rKQnRJzwQpEgFFNvn2mpuWto0pPHjLD"}"#,
                "7c73a5a1cb9764a9e23040fcfa1d0708ff9f2fa4802c3fb6e52c40e249f070db",
                "iILohNbNLQbISy7BI5pKb8yqy8+XjtMPe1htUoVpnRaYO3fKbnlw6HBQb8m69fU=",
            ),
            // 内存不是 4×线程数的倍数、线程数为奇数: 两边按同样的规则取整。
            (
                r#"{"kdf":"argon2id","salt":"YW5vdGhlciBzYWx0IG9mIDI0IGJ5dGVz","time":1,"memory":8195,"threads":3,"check":"M07hma4r/B3Lfx/JlfKOQPCAmIlXm/7GhTqVn18clJ+K1b52JFsaG9OjxVOCloIWaVp97p3V2J9J"}"#,
                "630a1ee51272b3db8978c6251c6cfa4ec9116d15e175c7de8ff27d204c90b4c8",
                "G2FQuD+MxEqen79SStryVq3bc0nJ8/izpLlKjU4yIT7KJzdEMWFSSyGaazrClVY=",
            ),
        ];
        for (params_json, key_hex, sealed) in vectors {
            let params: Params = serde_json::from_str(params_json).unwrap();
            let key = unlock("correct horse", &params).unwrap();
            assert_eq!(hex(key.as_bytes()), key_hex);
            assert_eq!(open(&key, "a#@user", sealed).unwrap(), "app-password 密码");
            // 参数原样写回: 字段名与顺序与 Go 相同。
            assert_eq!(serde_json::to_string(&params).unwrap(), params_json);
            // 本机加密的结果用同一格式解开。
            let mine = seal(&key, "a#@user", "app-password 密码").unwrap();
            assert_eq!(
                STANDARD.decode(&mine).unwrap().len(),
                NONCE_LEN + "app-password 密码".len() + 16
            );
            assert_eq!(open(&key, "a#@user", &mine).unwrap(), "app-password 密码");
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}
