//! 只连公网地址的 HTTP 客户端, 用于请求由发件人控制的地址
//! (发件方网站图标、邮件里的远程图片)。

mod body;
mod client;
#[cfg(test)]
pub(crate) mod test_server;
mod useragent;

pub(crate) use body::read_limited;
pub use client::{Client, SafeHttpError, public_ip};
pub use useragent::browser_user_agent;
