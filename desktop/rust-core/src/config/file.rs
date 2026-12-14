//! `config.json` 的整体结构与多个登录的登记。
//!
//! 应用可以同时登录多个 JMAP 服务器。`config.json` 的顶层字段仍然描述主登录 (旧版本照样读得懂,
//! 只是看不到其余的登录), 其余登录放在 `signIns` 里, 各带一个本机账号 id 的前缀 (见 [`crate::accountid`])。
//!
//! 前缀按 `lastSignIn` 递增分配, 删掉的登录不归还前缀: 受信发件人、译文、设置都按账号 id 记在本机,
//! 前缀复用会让新登录继承上一个登录留下的这些数据。

use serde::{Deserialize, Serialize};

use super::{Config, ConfigError};
use crate::gojson::null_as_default;

/// 附加登录前缀的固定开头, 后接序号。
const SIGN_IN_PREFIX: &str = "s";

/// 主登录以外的一个登录。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SignIn {
    /// 该登录的账号 id 前缀, 如 `s2`。
    #[serde(default, deserialize_with = "null_as_default")]
    pub id: String,
    #[serde(flatten)]
    pub config: Config,
}

/// `config.json` 的全部内容。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct File {
    /// 主登录, 字段直接写在顶层。
    #[serde(flatten)]
    pub config: Config,
    /// 其余登录, 按添加顺序。
    #[serde(
        default,
        deserialize_with = "null_as_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub sign_ins: Vec<SignIn>,
    /// 最后分配出去的前缀序号; 主登录算 1, 下一个附加登录是 s2。
    #[serde(
        default,
        deserialize_with = "null_as_default",
        skip_serializing_if = "is_zero"
    )]
    pub last_sign_in: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

impl File {
    /// 登记一个附加登录, 返回分配的前缀。前缀不会与任何用过的重复。
    pub fn add_sign_in(&mut self, config: Config) -> String {
        let id = self.reserve_sign_in();
        self.sign_ins.push(SignIn {
            id: id.clone(),
            config,
        });
        id
    }

    /// 分配一个新前缀但还不登记登录: 添加登录要先连通再落盘, 连通之前就得知道前缀。
    /// 连不通时前缀作废, 不会再分配给别的登录。
    pub fn reserve_sign_in(&mut self) -> String {
        if self.last_sign_in < 1 {
            self.last_sign_in = 1;
        }
        // 文件被手改过 (或从更新的版本降级回来) 时, 序号可能落后于已有的前缀: 跳过它们。
        for s in &self.sign_ins {
            if let Some(n) = sign_in_number(&s.id)
                && n > self.last_sign_in
            {
                self.last_sign_in = n;
            }
        }
        self.last_sign_in += 1;
        format!("{SIGN_IN_PREFIX}{}", self.last_sign_in)
    }

    /// 改写某个登录的配置, 附加登录不存在时登记它 (用 [`File::reserve_sign_in`] 分到的前缀)。空 id 是主登录。
    pub fn put_sign_in(&mut self, id: &str, config: Config) {
        if let Some(existing) = self.sign_in_mut(id) {
            *existing = config;
        } else {
            self.sign_ins.push(SignIn {
                id: id.to_owned(),
                config,
            });
        }
    }

    /// 删掉一个附加登录, 返回它原来的配置。`last_sign_in` 不回退。
    pub fn remove_sign_in(&mut self, id: &str) -> Option<Config> {
        let index = self.sign_ins.iter().position(|s| s.id == id)?;
        Some(self.sign_ins.remove(index).config)
    }

    /// 某个登录的配置, 空 id 是主登录。
    pub fn sign_in(&self, id: &str) -> Option<&Config> {
        if id.is_empty() {
            return Some(&self.config);
        }
        self.sign_ins.iter().find(|s| s.id == id).map(|s| &s.config)
    }

    fn sign_in_mut(&mut self, id: &str) -> Option<&mut Config> {
        if id.is_empty() {
            return Some(&mut self.config);
        }
        self.sign_ins
            .iter_mut()
            .find(|s| s.id == id)
            .map(|s| &mut s.config)
    }

    /// 改写某个已有登录的配置, 空 id 是主登录。
    pub fn set_sign_in(&mut self, id: &str, config: Config) -> Result<(), ConfigError> {
        let existing = self
            .sign_in_mut(id)
            .ok_or_else(|| ConfigError::UnknownSignIn(id.to_owned()))?;
        *existing = config;
        Ok(())
    }

    /// 已登录同一服务器、同一用户的登录前缀 (主登录为空串)。同一个身份不能登录两次。
    pub fn find(&self, session_endpoint: &str, username: &str) -> Option<&str> {
        let same = |c: &Config| {
            c.configured()
                && c.session_endpoint == session_endpoint
                && equal_fold(&c.username, username)
        };
        if same(&self.config) {
            return Some("");
        }
        self.sign_ins
            .iter()
            .find(|s| same(&s.config))
            .map(|s| s.id.as_str())
    }
}

/// 忽略大小写比较 (对应 Go 的 `strings.EqualFold`, 按逐字符转小写比较)。
fn equal_fold(a: &str, b: &str) -> bool {
    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

/// 前缀里的序号; 与 Go 的 `strconv.Atoi` 一样接受正负号。
fn sign_in_number(id: &str) -> Option<i64> {
    id.strip_prefix(SIGN_IN_PREFIX)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::super::AUTH_PASSWORD;
    use super::*;

    fn user(name: &str) -> Config {
        Config {
            username: name.to_owned(),
            ..Config::default()
        }
    }

    /// 删掉的登录不归还前缀, 新登录永远拿到没用过的前缀。
    #[test]
    fn add_sign_in_never_reuses_prefix() {
        let mut f = File::default();
        assert_eq!(f.add_sign_in(user("a")), "s2");
        assert_eq!(f.add_sign_in(user("b")), "s3");
        assert!(f.remove_sign_in("s3").is_some());
        assert_eq!(f.add_sign_in(user("c")), "s4");
        // 先分配前缀、连通后再登记; 没登记的前缀同样作废。
        let reserved = f.reserve_sign_in();
        assert_eq!(reserved, "s5");
        assert_eq!(f.sign_ins.len(), 2);
        f.put_sign_in(&reserved, user("d"));
        f.put_sign_in(&reserved, user("e"));
        assert_eq!(f.sign_in(&reserved).map(|c| c.username.as_str()), Some("e"));
        assert_eq!(f.sign_ins.len(), 3);
        assert_eq!(f.add_sign_in(Config::default()), "s6");
        // 序号落后于已有前缀 (手改过的文件) 时跳过它们。
        let mut g = File {
            sign_ins: vec![SignIn {
                id: "s7".to_owned(),
                config: Config::default(),
            }],
            ..File::default()
        };
        assert_eq!(g.add_sign_in(Config::default()), "s8");
    }

    #[test]
    fn find_and_set_sign_in() {
        let mut f = File {
            config: Config {
                session_endpoint: "https://a/jmap".to_owned(),
                auth_method: AUTH_PASSWORD.to_owned(),
                username: "Me@a".to_owned(),
                ..Config::default()
            },
            ..File::default()
        };
        let id = f.add_sign_in(Config {
            session_endpoint: "https://b/jmap".to_owned(),
            auth_method: AUTH_PASSWORD.to_owned(),
            username: "me@b".to_owned(),
            ..Config::default()
        });
        assert_eq!(f.find("https://a/jmap", "me@a"), Some(""));
        assert_eq!(f.find("https://b/jmap", "ME@B"), Some(id.as_str()));
        assert_eq!(
            f.find("https://b/jmap", "other@b"),
            None,
            "different user must not match"
        );
        f.set_sign_in(&id, user("x")).unwrap();
        assert_eq!(f.sign_in(&id).map(|c| c.username.as_str()), Some("x"));
        let err = f.set_sign_in("s9", Config::default()).unwrap_err();
        assert_eq!(
            crate::AppError::from(err).to_string(),
            r#"2021 unknown sign-in "s9""#
        );
    }
}
