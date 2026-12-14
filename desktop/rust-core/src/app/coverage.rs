//! Go 版绑定方法的移植进度。
//!
//! `testdata/App.d.ts` 是 Go 版 `wails generate module` 生成的界面绑定声明 (Go 删掉后仍留作清单),
//! 这里逐个检查内核是否已经认得这个方法名, 把已接入与未接入的清单打进测试日志
//! (`cargo test -p czlmail-core go_method_coverage -- --nocapture`)。

/// Go 版暴露给界面的方法名 (按声明顺序)。
fn go_methods() -> Vec<&'static str> {
    include_str!("testdata/App.d.ts")
        .lines()
        .filter_map(|line| line.strip_prefix("export function "))
        .filter_map(|rest| rest.split_once('(').map(|(name, _)| name))
        .collect()
}

#[test]
fn go_method_coverage() {
    let all = go_methods();
    assert_eq!(all.len(), 246, "App.d.ts should list every Go binding");
    let (done, todo): (Vec<&str>, Vec<&str>) = all.iter().partition(|m| super::implemented(m));
    println!(
        "Go App methods: {} total, {} dispatched, {} not yet",
        all.len(),
        done.len(),
        todo.len()
    );
    println!("dispatched: {}", done.join(" "));
    println!("not yet: {}", todo.join(" "));
}
