use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{AppError, AppResult};

/// 一次调用的位置参数。取参失败统一报 2998, 不把 serde 的原文给界面。
#[derive(Debug, Clone)]
pub(crate) struct Args {
    method: String,
    values: Vec<Value>,
}

impl Args {
    pub(crate) fn new(method: &str, values: Vec<Value>) -> Self {
        Self {
            method: method.to_owned(),
            values,
        }
    }

    /// 第 `index` 个参数。缺省的尾部参数按 `null` 解析 (Go 绑定对缺的参数取零值)。
    pub(crate) fn get<T: DeserializeOwned>(&self, index: usize) -> AppResult<T> {
        let value = self.values.get(index).unwrap_or(&Value::Null);
        T::deserialize(value).map_err(|err| {
            tracing::warn!(method = %self.method, index, %err, "bad argument");
            AppError::bad_arguments(&self.method)
        })
    }
}

/// 把方法结果转成 JSON。序列化自家类型不会失败, 失败说明类型写错了, 按内部错误报。
pub(crate) fn reply<T: serde::Serialize>(value: T) -> AppResult<Value> {
    serde_json::to_value(value).map_err(|err| {
        tracing::error!(%err, "serialize reply");
        AppError::new(2997, "serialize reply")
    })
}
