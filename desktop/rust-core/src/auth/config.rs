use std::fmt;
use std::sync::Arc;

use super::metadata::Metadata;

/// 按界面语言翻译回调页上的文字 (调用方传 i18n 的 `t`), 参数是中文原文。
pub type Translate = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// 一次已就绪的 OAuth 配置, 可直接用于取令牌。
#[derive(Clone)]
pub struct Config {
    pub metadata: Metadata,
    pub client_id: String,
    /// 必须与注册时一致, 交换授权码时服务器会校验。
    pub redirect_uri: String,
    pub scopes: Vec<String>,
    /// 为 None 时回调页显示原文 (中文)。
    pub text: Option<Translate>,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("metadata", &self.metadata)
            .field("client_id", &self.client_id)
            .field("redirect_uri", &self.redirect_uri)
            .field("scopes", &self.scopes)
            .finish_non_exhaustive()
    }
}

impl Config {
    pub(super) fn t(&self, source: &str) -> String {
        match &self.text {
            Some(t) => t(source),
            None => source.to_owned(),
        }
    }
}
