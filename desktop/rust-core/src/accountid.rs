//! 本机账号 id 的格式。
//!
//! 应用可以同时登录多个服务器 (每个登录是一个 JMAP 会话), 不同服务器的账号 id 会撞车
//! (Stalwart 的账号 id 只有一个字母)。本机缓存、设置、界面里的账号 id 因此带上登录的前缀:
//! `<前缀>~<服务器上的账号 id>`。主登录没有前缀, 账号 id 与服务器一致, 旧缓存不用迁移。
//! JMAP 的 id 只能是字母、数字、`-` 与 `_`, 不会含有分隔符, 拆分没有歧义。

/// 分隔登录前缀与服务器上的账号 id。
pub const SEPARATOR: char = '~';

/// 主登录的前缀。
pub const PRIMARY: &str = "";

/// 把登录前缀与服务器上的账号 id 拼成本机账号 id。
pub fn join(prefix: &str, server_id: &str) -> String {
    if prefix == PRIMARY {
        return server_id.to_owned();
    }
    format!("{prefix}{SEPARATOR}{server_id}")
}

/// 拆出本机账号 id 的登录前缀与服务器上的账号 id。没有前缀的属于主登录。
pub fn split(id: &str) -> (&str, &str) {
    id.split_once(SEPARATOR).unwrap_or((PRIMARY, id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_split() {
        let cases = [
            (PRIMARY, "c", "c"),
            (PRIMARY, "", ""),
            ("s2", "c", "s2~c"),
            ("s10", "a1-b_2", "s10~a1-b_2"),
        ];
        for (prefix, server, local) in cases {
            assert_eq!(join(prefix, server), local, "join({prefix:?}, {server:?})");
            assert_eq!(split(local), (prefix, server), "split({local:?})");
        }
    }
}
