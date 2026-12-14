//! AppUserModelID 与点击唤起用的类 ID。

#[cfg(any(windows, test))]
use sha1::{Digest, Sha1};

use super::App;

/// 正式版的 AppUserModelID。
pub const DEFAULT_APP_ID: &str = "net.czl.mail";

/// 正式版用于把 COM 激活回调路由回本进程的类 ID。
///
/// 必须是一个固定不变的值: Windows 会把它写进注册表, 每次构建换一个新 GUID 会
/// 在系统里堆下一串死条目, 且旧通知的点击将无处可去。
#[cfg(any(windows, test))]
const DEFAULT_ACTIVATOR_GUID: &str = "{8F3A2C41-6D5E-4B7A-9C18-2E4D7A9B0C31}";

/// 给每个 AppUserModelID 一个固定的类 ID。
///
/// 测试实例若与正式版共用同一个类 ID, 注册表里的唤起路径会被先启动的那个占住:
/// 点测试实例的通知可能拉起正式版, 反之亦然。由 ID 推导 (RFC 4122 第 5 版的格式)
/// 保证同一实例每次都得到同一个值, 不会在注册表里堆积死条目。
#[cfg(any(windows, test))]
pub(super) fn activator_guid(app_id: &str) -> String {
    if app_id == DEFAULT_APP_ID {
        return DEFAULT_ACTIVATOR_GUID.to_owned();
    }
    let mut sum: [u8; 20] = Sha1::digest(format!("{DEFAULT_ACTIVATOR_GUID}{app_id}")).into();
    sum[6] = (sum[6] & 0x0f) | 0x50;
    sum[8] = (sum[8] & 0x3f) | 0x80;
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02X}")).collect::<String>();
    format!(
        "{{{}-{}-{}-{}-{}}}",
        hex(&sum[0..4]),
        hex(&sum[4..6]),
        hex(&sum[6..8]),
        hex(&sum[8..10]),
        hex(&sum[10..16])
    )
}

/// 通知归属的应用 (Go `notifyApp`): `instance_id` 取 [`crate::paths::instance_id`];
/// 测试实例在名字后标出实例名, 与正式版的通知一眼可分。
pub fn app_for_instance(instance_id: &str, icon: Vec<u8>) -> App {
    let name = match instance_id.strip_prefix("net.czl.mail.") {
        Some(instance) => format!("CZL Mail ({instance})"),
        None => "CZL Mail".to_owned(),
    };
    App {
        id: instance_id.to_owned(),
        name,
        icon,
    }
}

#[cfg(test)]
mod tests {
    use regex::Regex;

    use super::*;

    #[test]
    fn test_activator_guid() {
        assert_eq!(
            activator_guid(DEFAULT_APP_ID),
            DEFAULT_ACTIVATOR_GUID,
            "default app must keep its registered GUID"
        );
        let dev = activator_guid("net.czl.mail.cs-dev");
        assert_ne!(
            dev, DEFAULT_ACTIVATOR_GUID,
            "test instance must not share the release GUID"
        );
        assert_eq!(
            dev,
            activator_guid("net.czl.mail.cs-dev"),
            "GUID must be stable across launches"
        );
        assert_ne!(
            dev,
            activator_guid("net.czl.mail.notes-test"),
            "instances must get distinct GUIDs"
        );
        let re = Regex::new(
            r"^\{[0-9A-F]{8}-[0-9A-F]{4}-5[0-9A-F]{3}-[89AB][0-9A-F]{3}-[0-9A-F]{12}\}$",
        )
        .unwrap();
        assert!(re.is_match(&dev), "not a braced version 5 GUID: {dev}");
    }

    #[test]
    fn instance_name_shown() {
        assert_eq!(
            app_for_instance("net.czl.mail", Vec::new()).name,
            "CZL Mail"
        );
        let dev = app_for_instance("net.czl.mail.cs-dev", vec![1]);
        assert_eq!(dev.name, "CZL Mail (cs-dev)");
        assert_eq!(dev.id, "net.czl.mail.cs-dev");
        assert_eq!(dev.icon, [1]);
    }
}
