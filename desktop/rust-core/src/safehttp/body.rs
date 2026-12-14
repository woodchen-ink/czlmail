/// 读响应正文, 最多 `limit` 字节 (同 Go 的 `io.ReadAll(io.LimitReader(body, limit))`)。
///
/// 读到一半出错时把已读到的部分与错误一起返回: 有的调用方 (解析首页图标声明)
/// 拿到部分内容也照用。
pub(crate) async fn read_limited(
    resp: &mut reqwest::Response,
    limit: usize,
) -> (Vec<u8>, Option<reqwest::Error>) {
    let mut out = Vec::new();
    while out.len() < limit {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                let take = limit.saturating_sub(out.len());
                out.extend(chunk.iter().take(take));
            }
            Ok(None) => break,
            Err(err) => return (out, Some(err)),
        }
    }
    (out, None)
}
