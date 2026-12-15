//! 正文图片的磁盘缓存: 邮件里的远程图片与内嵌 (cid) 图片。
//!
//! 一张图一个文件, 文件名是键的 SHA-256; 首行存内容类型, 其后是原始字节。
//! 按最近使用淘汰: 读命中时刷新修改时间, 总量超过上限时从最久没用的删起, 删到上限的 90%。
//! 文件格式与 Go 版相同, 升级后旧缓存照用。

mod cache;
mod sniff;

pub use cache::{Cache, DEFAULT_MAX_BYTES, ImgCacheError};
pub use sniff::image_type;
pub(crate) use sniff::{declared_svg, sniff_bitmap};
