use serde_json::Value;

/// 后端推给界面的事件出口, 由装载内核的壳实现。
///
/// 事件名与参数同 Go 版的 `runtime.EventsEmit` (如 `mail:changed`), 参数按位置展开给回调。
/// 实现不能阻塞: 内核会在同步与写操作的路径上直接调用。
pub trait EventSink: Send + Sync + 'static {
    fn emit(&self, name: &str, args: Vec<Value>);
}
