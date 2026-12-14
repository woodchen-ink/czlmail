//! 本地路径 (`/czl-avatar`、`/czl-blob`、`/czl-remote` 等) 的请求与响应。
//!
//! Go 版由 Wails AssetServer 在与界面同源的地址下处理这些路径 (`main.go` 的 `assetHandler`)。
//! 桌面壳把同源的请求原样转给 [`LocalHttp`], 自己不解析路径、不加业务响应头:
//! `Cache-Control: no-store`、`X-Content-Type-Options: nosniff`、`Content-Security-Policy: sandbox`、
//! `Content-Disposition` 都由实现给出 (安全边界见仓库 CLAUDE.md「本地路径」)。
//! iOS / Android 的原生壳以后也走同一个接口。

/// 一次本地路径请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalRequest {
    /// 大写的 HTTP 方法, 如 `GET`。
    pub method: String,
    /// 路径与查询串, 以 `/` 开头, 如 `/czl-avatar?email=a%40b.c`。不含源。
    pub path_and_query: String,
    /// 请求头 (名字小写)。
    pub headers: Vec<(String, String)>,
}

impl LocalRequest {
    /// 不含查询串的路径。
    pub fn path(&self) -> &str {
        self.path_and_query
            .split_once('?')
            .map_or(self.path_and_query.as_str(), |(path, _)| path)
    }

    /// 查询串 (不含 `?`), 没有时为空串。
    pub fn query(&self) -> &str {
        self.path_and_query
            .split_once('?')
            .map_or("", |(_, query)| query)
    }

    /// 按名字 (不分大小写) 取第一个请求头。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// 本地路径的响应。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl LocalResponse {
    /// 只有状态码与 `no-store` 的空响应 (未找到、方法不对等)。
    pub fn empty(status: u16) -> Self {
        Self {
            status,
            headers: vec![("Cache-Control".to_owned(), "no-store".to_owned())],
            body: Vec::new(),
        }
    }
}

/// 处理本地路径的一方 (内核)。壳只认得以 [`PREFIX`] 开头的路径, 其余当界面资源处理。
#[async_trait::async_trait]
pub trait LocalHttp: Send + Sync {
    async fn serve(&self, request: LocalRequest) -> LocalResponse;
}

/// 本地路径的公共前缀: 界面资源 (`_next/`、`pdfjs/` 等) 不会以它开头。
pub const PREFIX: &str = "/czl-";

/// 路径是否归 [`LocalHttp`] 处理。
pub fn is_local_path(path: &str) -> bool {
    path.starts_with(PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(path_and_query: &str) -> LocalRequest {
        LocalRequest {
            method: "GET".to_owned(),
            path_and_query: path_and_query.to_owned(),
            headers: vec![("accept".to_owned(), "image/*".to_owned())],
        }
    }

    #[test]
    fn splits_path_and_query() {
        let req = request("/czl-avatar?email=a%40b.c&size=2");
        assert_eq!(req.path(), "/czl-avatar");
        assert_eq!(req.query(), "email=a%40b.c&size=2");
        let bare = request("/czl-blob");
        assert_eq!(bare.path(), "/czl-blob");
        assert_eq!(bare.query(), "");
    }

    #[test]
    fn header_lookup_ignores_case() {
        let req = request("/czl-blob");
        assert_eq!(req.header("Accept"), Some("image/*"));
        assert_eq!(req.header("range"), None);
    }

    #[test]
    fn only_czl_paths_are_local() {
        assert!(is_local_path("/czl-avatar"));
        assert!(is_local_path("/czl-remote"));
        assert!(!is_local_path("/_next/static/app.js"));
        assert!(!is_local_path("/index.html"));
        assert!(!is_local_path("czl-avatar"));
    }
}
