//! 开发用的检查: 以离线状态打开一份真实数据的拷贝 (Go 版写下的 cache.db / notes.db / config.json),
//! 按计划文件逐个调用界面方法, 记录结果与耗时。用来确认 Rust 版能原地接手 Go 版的数据, 并与 Go 版对比。
//!
//! 只读拷贝, 不连服务器: 不恢复会话, 需要会话的调用直接报未登录。数据目录里是用户的私人邮件,
//! 输出文件只留在本机。
//!
//! ```text
//! CZLMAIL_INSTANCE=<实例> cargo run -p czlmail-core --release --example open_real -- <数据目录> <plan.json> <out.json> [重复次数]
//! ```
//!
//! 计划文件: `{"steps":[{"name":"…","method":"ListEmails","args":[…]}]}`。
//! 输出: 每步的结果 (第一次调用)、出错信息、各次耗时 (微秒) 与中位数, 以及启动 (读配置 + 开库) 的耗时。

use std::{path::PathBuf, sync::Arc, time::Instant};

use czlmail_core::{App, AppOptions, EventSink};
use serde_json::{Value, json};

struct NoEvents;

impl EventSink for NoEvents {
    fn emit(&self, _name: &str, _args: Vec<Value>) {}
}

fn median(times: &mut [u128]) -> u128 {
    times.sort_unstable();
    times.get(times.len() / 2).copied().unwrap_or_default()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut argv = std::env::args().skip(1);
    let usage = "usage: open_real <data dir> <plan.json> <out.json> [repeat]";
    let data_dir = PathBuf::from(argv.next().ok_or(usage)?);
    let plan_path = argv.next().ok_or(usage)?;
    let out_path = argv.next().ok_or(usage)?;
    let repeat: usize = argv.next().map(|s| s.parse()).transpose()?.unwrap_or(5);
    if std::env::var("CZLMAIL_INSTANCE")
        .unwrap_or_default()
        .is_empty()
    {
        return Err("set CZLMAIL_INSTANCE so the keychain service is not the real one".into());
    }

    let plan: Value = serde_json::from_slice(&std::fs::read(&plan_path)?)?;
    let steps = plan["steps"].as_array().ok_or("plan has no steps")?;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let started = Instant::now();
    let app = App::new(AppOptions::new(
        data_dir,
        "dev".to_owned(),
        Arc::new(NoEvents),
    ));
    // 只读配置、开缓存库; 不恢复会话 (那一步要连服务器)。
    let restore = app.startup();
    let startup_us = started.elapsed().as_micros();
    eprintln!(
        "startup {startup_us}us, {} sign-in(s) would be restored",
        restore.len()
    );

    let mut results = Vec::with_capacity(steps.len());
    for step in steps {
        let name = step["name"].as_str().unwrap_or_default();
        let method = step["method"].as_str().unwrap_or_default();
        let args = step["args"].as_array().cloned().unwrap_or_default();
        // 第一次单独计时 (冷), 之后连续 `repeat` 次: 各次的中位数与总平均。
        let t = Instant::now();
        let first = runtime.block_on(app.call(method, args.clone()));
        let first_us = t.elapsed().as_micros();
        let mut times = Vec::with_capacity(repeat);
        let all = Instant::now();
        for _ in 0..repeat.max(1) {
            let t = Instant::now();
            let _ = runtime.block_on(app.call(method, args.clone()));
            times.push(t.elapsed().as_micros());
        }
        let mean_us = all.elapsed().as_micros() as f64 / repeat.max(1) as f64;
        let (result, error) = match first {
            Ok(value) => (value, Value::Null),
            Err(err) => (Value::Null, json!(err.to_string())),
        };
        let median_us = median(&mut times);
        if !error.is_null() {
            eprintln!("{name}: {error}");
        }
        results.push(json!({
            "name": name,
            "method": method,
            "result": result,
            "error": error,
            "firstUs": first_us,
            "medianUs": median_us,
            "meanUs": mean_us,
        }));
    }
    let out = json!({"startupUs": startup_us, "steps": results});
    std::fs::write(&out_path, serde_json::to_vec(&out)?)?;
    Ok(())
}
