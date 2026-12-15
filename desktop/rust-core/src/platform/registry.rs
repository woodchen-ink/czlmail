//! HKCU 下的注册表读写, 路径都相对一个可替换的根。
//!
//! 程序里根就是 HKCU 本身; 测试把根换成 `HKCU\Software\czlmail-rust-test\<名字>`,
//! 不会碰到本机真实的开机自启、协议登记与默认应用。

use std::io;

use windows_registry::CURRENT_USER;

/// `ERROR_FILE_NOT_FOUND` 对应的 HRESULT: 键或值不存在。
const HRESULT_NOT_FOUND: i32 = 0x8007_0002_u32 as i32;

#[derive(Debug)]
pub(super) struct Hive {
    /// 根键相对 HKCU 的路径; 空串表示 HKCU 本身。
    prefix: String,
}

impl Hive {
    pub(super) fn current_user() -> Self {
        Self {
            prefix: String::new(),
        }
    }

    /// 测试用的独立根, 带进程号, 并行的测试进程互不干扰; 离开作用域时整棵删掉。
    #[cfg(test)]
    pub(super) fn scratch(name: &str) -> Self {
        Self {
            prefix: format!(r"Software\czlmail-rust-test\{name}-{}", std::process::id()),
        }
    }

    fn path(&self, path: &str) -> String {
        if self.prefix.is_empty() {
            path.to_owned()
        } else {
            format!(r"{}\{path}", self.prefix)
        }
    }

    /// 在 `path` 下写入一组字符串值, 键不存在时创建。
    pub(super) fn set_values(&self, path: &str, values: &[(&str, &str)]) -> io::Result<()> {
        let key = CURRENT_USER
            .create(self.path(path))
            .map_err(io::Error::from)?;
        for (name, value) in values {
            key.set_string(name, value).map_err(io::Error::from)?;
        }
        Ok(())
    }

    /// 读一个字符串值; 键或值不存在、类型不对时为 None。
    pub(super) fn get_string(&self, path: &str, name: &str) -> Option<String> {
        CURRENT_USER
            .open(self.path(path))
            .and_then(|key| key.get_string(name))
            .ok()
    }

    /// 删一个值; 键或值本来就不存在不算失败。
    pub(super) fn delete_value(&self, path: &str, name: &str) -> io::Result<()> {
        let key = match CURRENT_USER.options().write().open(self.path(path)) {
            Ok(key) => key,
            Err(err) if err.code().0 == HRESULT_NOT_FOUND => return Ok(()),
            Err(err) => return Err(err.into()),
        };
        match key.remove_value(name) {
            Err(err) if err.code().0 != HRESULT_NOT_FOUND => Err(err.into()),
            _ => Ok(()),
        }
    }

    /// 递归删除一个键及其全部子键; 不存在不算失败。
    pub(super) fn delete_tree(&self, path: &str) -> io::Result<()> {
        match CURRENT_USER.remove_tree(self.path(path)) {
            Err(err) if err.code().0 != HRESULT_NOT_FOUND => Err(err.into()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
impl Drop for Hive {
    fn drop(&mut self) {
        if !self.prefix.is_empty() {
            let _ = CURRENT_USER.remove_tree(&self.prefix);
        }
    }
}
