//! 待接线: 内核的 `App` 还没实现 [`LocalHttp`] 与 [`ShellHooks`] (本地路径的处理器、
//! `handleArgs` 随各自模块移植)。接上之前壳用这里的明确「未实现」行为, 不冒充内核:
//! 本地路径一律 404, 启动参数不处理 (再次启动时只唤出窗口)。接线时把 `lib.rs` 里的
//! `Unwired` 换成内核的实现并删掉本文件。

use czlmail_core::{
    local_http::{LocalHttp, LocalRequest, LocalResponse},
    shell::ShellHooks,
};

pub(crate) struct Unwired;

#[async_trait::async_trait]
impl LocalHttp for Unwired {
    async fn serve(&self, request: LocalRequest) -> LocalResponse {
        tracing::warn!(
            path = request.path(),
            "local path is not wired to the core yet"
        );
        let mut response = LocalResponse::empty(404);
        response
            .headers
            .push(("X-Content-Type-Options".to_owned(), "nosniff".to_owned()));
        response
    }
}

impl ShellHooks for Unwired {
    fn handle_args(&self, args: &[String]) -> bool {
        // 参数里可能有邮箱地址与文件路径, 只记个数。
        tracing::warn!(
            count = args.len(),
            "launch arguments are not wired to the core yet"
        );
        false
    }
}
