//! 回环端口上的极简 HTTP/1.1: 每个连接读一个请求、回一个响应后关闭。
//!
//! 只服务于授权回调 (浏览器打一次 `/callback`, 可能顺带要一次 favicon), 用不着完整的服务器框架。

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// 请求头的上限; 回调地址带着授权码与 state, 远小于这个数。
const MAX_HEAD: usize = 16 * 1024;
/// 请求体的上限。回调不用请求体, 只有测试里的假令牌端点要读表单。
#[cfg(test)]
const MAX_BODY: usize = 1 << 20;
/// 一个连接从建立到读完请求的上限, 防止空连接一直占着。
const READ_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) struct Request {
    /// 请求行里的目标, 如 `/callback?code=..&state=..`。
    pub(super) target: String,
    #[cfg(test)]
    pub(super) body: Vec<u8>,
}

impl Request {
    pub(super) fn path(&self) -> &str {
        self.target.split(['?', '#']).next().unwrap_or_default()
    }

    pub(super) fn query(&self) -> &str {
        self.target
            .split_once('?')
            .map(|(_, q)| q.split('#').next().unwrap_or_default())
            .unwrap_or_default()
    }
}

/// 首个同名参数的值 (同 Go 的 `url.Values.Get`), 没有时为空串。
pub(super) fn form_value(query: &str, key: &str) -> String {
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

/// 读一个请求; 格式不对、超长或超时返回 None。
pub(super) async fn read_request(stream: &mut TcpStream) -> Option<Request> {
    tokio::time::timeout(READ_TIMEOUT, read_request_inner(stream))
        .await
        .ok()
        .flatten()
}

async fn read_request_inner(stream: &mut TcpStream) -> Option<Request> {
    let mut buf = Vec::with_capacity(1024);
    let head_end = loop {
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > MAX_HEAD {
            return None;
        }
        let mut chunk = [0u8; 2048];
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(chunk.get(..n)?);
    };

    let head = std::str::from_utf8(buf.get(..head_end)?).ok()?;
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next()?.split(' ');
    request_line.next()?; // 方法: 回调不区分 GET / POST, 同 Go 的 ServeMux。
    let target = request_line.next()?.to_owned();

    #[cfg(test)]
    {
        let content_length = lines
            .filter_map(|l| l.split_once(':'))
            .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.trim().parse::<usize>().ok())
            .unwrap_or(0);
        if content_length > MAX_BODY {
            return None;
        }
        let mut body = buf.get(head_end + 4..)?.to_vec();
        while body.len() < content_length {
            let mut chunk = [0u8; 4096];
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            body.extend_from_slice(chunk.get(..n)?);
        }
        body.truncate(content_length);
        Some(Request { target, body })
    }
    #[cfg(not(test))]
    {
        Some(Request { target })
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// 回一个响应并关闭连接。
pub(super) async fn write_response(
    stream: &mut TcpStream,
    status: u16,
    headers: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "",
    };
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    for (name, value) in headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_path_and_query() {
        let req = Request {
            target: "/callback?code=a+b&state=%2Fx&code=2#frag".into(),
            body: Vec::new(),
        };
        assert_eq!(req.path(), "/callback");
        assert_eq!(form_value(req.query(), "code"), "a b");
        assert_eq!(form_value(req.query(), "state"), "/x");
        assert_eq!(form_value(req.query(), "error"), "");
    }
}
