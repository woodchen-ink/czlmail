//! 与某人的往来邮件 (通讯录详情的「往来邮件」)。

use rusqlite::{params_from_iter, types::Value};

use super::{
    Store, StoreError, StoreResult,
    query::{EmailSummary, SUMMARY_COLUMNS, query_summaries},
    sql_util::{count, escape_like, text},
};

/// 往来邮件按方向筛选。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Direction {
    /// 对方是发件人或收件人 (Go 的 `""`)。
    #[default]
    All,
    /// 对方发来的: 发件人是对方 (`"from"`)。
    From,
    /// 发给对方的: 收件人 / 抄送 / 密送里有对方 (`"to"`)。
    To,
}

impl Direction {
    /// 界面传来的方向; 不认识的按全部处理, 与 Go 的 switch 默认分支一致。
    pub fn parse(s: &str) -> Self {
        match s {
            "from" => Self::From,
            "to" => Self::To,
            _ => Self::All,
        }
    }

    /// 各方向要匹配的地址列。
    fn columns(self) -> &'static [&'static str] {
        match self {
            Self::From => &["from_json"],
            Self::To => &["to_json", "cc_json", "bcc_json"],
            Self::All => &["from_json", "to_json", "cc_json", "bcc_json"],
        }
    }
}

/// 地址比较前统一成小写、去掉首尾空白。
/// (与 trust 模块的 `NormalizeAddress` 相同; 那部分由另一子任务移植, 合并时改用它。)
fn normalize_address(addr: &str) -> String {
    addr.trim().to_lowercase()
}

/// 「地址列里出现任一地址」的条件。
/// 地址在 JSON 里以 "email":"x" 出现, 带上引号避免子串误中。
fn correspondence_where(
    addresses: &[String],
    direction: Direction,
) -> Option<(String, Vec<Value>)> {
    let mut conds = Vec::new();
    let mut args = Vec::new();
    for raw in addresses {
        let addr = normalize_address(raw);
        if addr.is_empty() {
            continue;
        }
        let like = format!("%\"email\":\"{}\"%", escape_like(&addr));
        for col in direction.columns() {
            conds.push(format!(r"LOWER(e.{col}) LIKE ? ESCAPE '\'"));
            args.push(text(&like));
        }
    }
    (!conds.is_empty()).then(|| (format!("({})", conds.join(" OR ")), args))
}

impl Store {
    /// 分页列出与这些地址往来的邮件, 跨全部账号按收件时间倒序; 同时返回本地命中的总数。
    pub fn emails_with(
        &self,
        addresses: &[String],
        direction: Direction,
        limit: usize,
        offset: usize,
    ) -> StoreResult<(Vec<EmailSummary>, i64)> {
        let Some((wheres, args)) = correspondence_where(addresses, direction) else {
            return Ok((Vec::new(), 0));
        };
        let list_sql = format!(
            "SELECT {}
             FROM emails e
             WHERE {wheres}
             ORDER BY e.received_at DESC, e.id
             LIMIT ? OFFSET ?",
            *SUMMARY_COLUMNS
        );
        self.read(|db| {
            let total: i64 = db
                .query_row(
                    &format!("SELECT COUNT(*) FROM emails e WHERE {wheres}"),
                    params_from_iter(&args),
                    |r| r.get(0),
                )
                .map_err(StoreError::query)?;
            let page = [count(limit), count(offset)];
            let list = query_summaries(db, &list_sql, params_from_iter(args.iter().chain(&page)))?;
            Ok((list, total))
        })
    }

    /// 与某地址往来的最近邮件(发件人或收件人含该地址), 跨全部账号。
    pub fn recent_emails_with(
        &self,
        address: &str,
        limit: usize,
    ) -> StoreResult<Vec<EmailSummary>> {
        self.emails_with(&[address.to_owned()], Direction::All, limit, 0)
            .map(|(list, _)| list)
    }
}

#[cfg(test)]
mod tests {
    use super::Direction;
    use crate::store::{
        email::{Address, Email, upsert_emails},
        test_util::{at, ids, mail},
        testing,
    };

    fn addr(email: &str) -> Address {
        Address {
            email: email.into(),
            ..Address::default()
        }
    }

    /// 往来邮件用 LIKE ... ESCAPE '\'; 转义符丢了时 SQLite 直接报错,
    /// 通讯录点开联系人就是 "SQL logic error: ESCAPE expression must be a single character"。
    /// (Go 用例里另有 SearchCorrespondents 的一行, 那个方法在通讯录部分, 不在本任务。)
    #[test]
    fn correspondent_queries() {
        let (s, _dir) = testing::open();
        let msgs = [
            Email {
                subject: "hello".into(),
                from: vec![Address {
                    name: "Zhang_Wei".into(),
                    email: "zhang_wei@example.com".into(),
                }],
                ..mail("m1", &[], at(2), &[])
            },
            Email {
                subject: "other".into(),
                from: vec![Address {
                    name: "Li".into(),
                    email: "zhangxwei@example.com".into(),
                }],
                ..mail("m2", &[], at(1), &[])
            },
        ];
        s.write(|tx| upsert_emails(tx, "c", &msgs)).unwrap();
        let got = s.recent_emails_with("zhang_wei@example.com", 10).unwrap();
        // 下划线按字面匹配, 不能把 zhangxwei 也算进来。
        assert_eq!(ids(&got), ["m1"]);
    }

    /// 往来邮件按方向筛选: 对方发来的只看发件人, 发给对方的看收件人/抄送/密送; 联系人的多个邮箱一起算。
    #[test]
    fn emails_with_direction() {
        let (s, _dir) = testing::open();
        let me = addr("me@example.com");
        let msg = |id: &str, from: Address, to: Vec<Address>, bcc: Vec<Address>, i: i64| Email {
            from: vec![from],
            to,
            bcc,
            ..mail(id, &[], at(i), &[])
        };
        let msgs = [
            msg("in1", addr("Bob@Example.com"), vec![me.clone()], vec![], 5),
            msg("out1", me.clone(), vec![addr("bob@example.com")], vec![], 4),
            msg(
                "out2",
                me.clone(),
                vec![],
                vec![addr("bob@work.example")],
                3,
            ),
            msg("in2", addr("bob@work.example"), vec![me.clone()], vec![], 2),
            msg("other", addr("alice@example.com"), vec![me], vec![], 1),
        ];
        s.write(|tx| upsert_emails(tx, "c", &msgs)).unwrap();
        let addrs = ["bob@example.com", "bob@work.example"].map(String::from);
        for (dir, want, total) in [
            (Direction::All, "in1,out1,out2,in2", 4),
            (Direction::From, "in1,in2", 2),
            (Direction::To, "out1,out2", 2),
        ] {
            let (got, n) = s.emails_with(&addrs, dir, 10, 0).unwrap();
            assert_eq!(ids(&got).join(","), want, "{dir:?}");
            assert_eq!(n, total, "{dir:?}");
        }
        let (page, total) = s.emails_with(&addrs, Direction::All, 2, 2).unwrap();
        assert_eq!(ids(&page).join(","), "out2,in2");
        assert_eq!(total, 4);
    }
}
