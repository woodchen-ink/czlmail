//! 界面契约的覆盖检查。
//!
//! `frontend/wailsjs/go/main/App.d.ts` 是界面调用的方法清单 (手工维护的契约, 见 `frontend/wailsjs/README.md`),
//! 这里逐个检查内核是否已经认得这个方法名: 界面新加方法而内核没接上时测试失败。

/// 界面能调用的方法名 (按声明顺序)。
fn ui_methods() -> Vec<&'static str> {
    include_str!("../../../frontend/wailsjs/go/main/App.d.ts")
        .lines()
        .filter_map(|line| line.strip_prefix("export function "))
        .filter_map(|rest| rest.split_once('(').map(|(name, _)| name))
        .collect()
}

#[test]
fn ui_methods_dispatched() {
    let all = ui_methods();
    assert!(
        all.len() >= 246,
        "App.d.ts lists only {} methods",
        all.len()
    );
    let todo: Vec<&str> = all
        .iter()
        .copied()
        .filter(|m| !super::implemented(m))
        .collect();
    assert!(
        todo.is_empty(),
        "not dispatched by the kernel: {}",
        todo.join(" ")
    );
}
