//! 一轮全账号同步 (连上或重连后那一轮) 的进度。

use serde::Serialize;

use super::{Syncer, lock};

/// 首次登录时缓存是空的, 这一轮要逐个账号引导; 界面据此显示「正在同步」而不是空列表。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RoundStatus {
    pub running: bool,
    /// 已经同步完邮件的账号数 (按账号计)。
    pub done: usize,
    /// 账号总数。
    pub total: usize,
    /// 这一轮里第一个失败账号的错误, 一轮结束后才有意义。
    pub error: String,
}

impl Syncer {
    /// 当前这一轮全账号同步的进度。
    pub fn round(&self) -> RoundStatus {
        lock(&self.round).clone()
    }

    pub(super) fn set_round(&self, status: &RoundStatus) {
        *lock(&self.round) = status.clone();
        self.events.round(status);
    }

    /// 个人账号排最前: 用户登录后先看的是自己的收件箱, 不该排在共享邮箱后面等。
    pub(super) fn ordered_accounts(&self) -> Vec<String> {
        let mut ids = self.accounts();
        ids.sort_by(|a, b| {
            let (pa, pb) = (self.is_personal(a), self.is_personal(b));
            pb.cmp(&pa).then_with(|| a.cmp(b))
        });
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{session_with, syncer_with_session};
    use serde_json::json;

    #[test]
    fn test_ordered_accounts_personal_first() {
        let (s, _dir) = syncer_with_session(
            session_with(json!({"a": {}, "z": {"isPersonal": true}, "b": {}})),
            "",
        );
        assert_eq!(s.ordered_accounts(), vec!["z", "a", "b"]);
    }
}
