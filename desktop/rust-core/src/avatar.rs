//! 发件人头像: Gravatar 优先, 其次发件域的 BIMI 徽标, 再次网站图标,
//! 都没有时由界面显示首字母。
//!
//! 所有上游请求都由本进程代理并缓存, 界面只访问本地的 /czl-avatar 路径。
//! 若让 WebView 直接去拉发件人域名的图标, 等于每滚动一次列表就向发件方
//! 报告一次"这个人正在看你的邮件"—— 与远程图片拦截要防的是同一件事。

mod bimi;
mod cache;
mod service;
mod site_icon;
mod upstream;

pub use cache::{AvatarCache, CachedAvatar};
pub use service::{AvatarResponse, PATH, Service};
pub use upstream::AvatarError;
