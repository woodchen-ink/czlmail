//! 编进程序的语言文件, 与界面共用 `frontend/lib/i18n/<id>.json`。
//!
//! Go 版用 `//go:embed` 按通配符收进全部 json; `include_str!` 不能通配, 加语言时在这里加一行
//! (测试会核对目录里的每个 json 都登记了)。

/// `(语言 id, 文件内容)`。
pub(super) const FILES: &[(&str, &str)] = &[
    ("cs", include_str!("../../../frontend/lib/i18n/cs.json")),
    ("en", include_str!("../../../frontend/lib/i18n/en.json")),
    ("ru", include_str!("../../../frontend/lib/i18n/ru.json")),
];
