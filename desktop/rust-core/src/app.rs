//! 界面调用的入口。
//!
//! 方法按领域分在 `app/<领域>.rs`, 每个文件提供一个 `dispatch`: 认得方法名就处理并返回
//! `Some`, 不认得返回 `None` 交给下一个领域。新增方法只动自己领域的文件。

mod args;
mod system;

use std::{path::PathBuf, sync::Arc};

use serde_json::Value;

use crate::{AppError, AppResult, EventSink};

pub(crate) use args::Args;

pub struct AppOptions {
    /// 数据目录, 一般取 [`crate::paths::data_dir`]; 测试传临时目录。
    pub data_dir: PathBuf,
    /// 构建时注入的版本号 (git tag), 未注入时为 `dev`。
    pub version: String,
    pub events: Arc<dyn EventSink>,
}

pub struct App {
    pub(crate) data_dir: PathBuf,
    pub(crate) version: String,
    pub(crate) events: Arc<dyn EventSink>,
}

impl App {
    pub fn new(options: AppOptions) -> Arc<Self> {
        Arc::new(Self {
            data_dir: options.data_dir,
            version: options.version,
            events: options.events,
        })
    }

    /// 按方法名调用。`args` 是按位置排列的参数, 返回值是该方法结果的 JSON
    /// (没有返回值的方法为 `null`)。
    pub async fn call(self: &Arc<Self>, method: &str, args: Vec<Value>) -> AppResult<Value> {
        let args = Args::new(method, args);
        if let Some(result) = system::dispatch(self, method, &args).await {
            return result;
        }
        tracing::warn!(method, "call to a method the core does not implement yet");
        Err(AppError::not_implemented(method))
    }

    pub(crate) fn emit(&self, name: &str, args: Vec<Value>) {
        self.events.emit(name, args);
    }
}
