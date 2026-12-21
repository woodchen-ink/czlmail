//! 联系人姓名的组合: 名在前还是姓在前、按名还是按姓排序 (设置里的「姓名显示」), 以及判断全名是不是用户自己起的显示名。

use std::sync::atomic::{AtomicU8, Ordering};

/// 姓名的先后。整个进程共用一份, 启动时与改设置时由应用设定。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NameStyle {
    /// 为真时显示 "姓 名" (如 "Nováková Jana"), 否则 "名 姓"。
    pub surname_first: bool,
    /// 为真时列表按姓排序, 否则按名。
    pub sort_by_surname: bool,
}

const SURNAME_FIRST: u8 = 1;
const SORT_BY_SURNAME: u8 = 2;

static STYLE: AtomicU8 = AtomicU8::new(0);

impl NameStyle {
    /// 当前设定。
    pub fn current() -> Self {
        let bits = STYLE.load(Ordering::Relaxed);
        Self {
            surname_first: bits & SURNAME_FIRST != 0,
            sort_by_surname: bits & SORT_BY_SURNAME != 0,
        }
    }

    /// 设为当前; 返回是否与原来不同 (不同时已存的显示名与排序键要重算)。
    pub fn apply(self) -> bool {
        let mut bits = 0;
        if self.surname_first {
            bits |= SURNAME_FIRST;
        }
        if self.sort_by_surname {
            bits |= SORT_BY_SURNAME;
        }
        STYLE.swap(bits, Ordering::Relaxed) != bits
    }
}

/// 姓名的各部分, 同一类的多个组件以空格连接。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NameParts {
    /// 称谓 (title / prefix), 如 "Ing."。
    pub prefix: String,
    pub given: String,
    /// 中间名 (given2)。
    pub middle: String,
    /// 姓, 含第二个姓 (surname2)。
    pub surname: String,
    /// 后缀 (generation / credential), 如 "Ph.D."。
    pub suffix: String,
}

impl NameParts {
    /// 按 JSContact 组件的 kind 归类 (旧写法 prefix、additional、middle、suffix 也认)。
    pub fn push(&mut self, kind: &str, value: &str) {
        let slot = match kind {
            "title" | "prefix" => &mut self.prefix,
            "given" => &mut self.given,
            "given2" | "additional" | "middle" => &mut self.middle,
            "surname" | "surname2" => &mut self.surname,
            "generation" | "credential" | "suffix" => &mut self.suffix,
            _ => return,
        };
        let value = value.trim();
        if value.is_empty() {
            return;
        }
        if !slot.is_empty() {
            slot.push(' ');
        }
        slot.push_str(value);
    }

    fn has_name(&self) -> bool {
        !self.given.trim().is_empty() || !self.surname.trim().is_empty()
    }

    /// 显示用的全名; 没有名也没有姓时为空。
    /// 中文姓名一律姓在前且不加空格; 其余按 `surname_first` 用空格连接, 称谓在最前、后缀在最后。
    pub fn compose(&self, surname_first: bool) -> String {
        if !self.has_name() {
            return String::new();
        }
        let cjk = [
            &self.prefix,
            &self.surname,
            &self.middle,
            &self.given,
            &self.suffix,
        ];
        if cjk.iter().any(|v| super::contact::is_cjk(v)) {
            return join(cjk, "");
        }
        if surname_first {
            join(
                [
                    &self.prefix,
                    &self.surname,
                    &self.given,
                    &self.middle,
                    &self.suffix,
                ],
                " ",
            )
        } else {
            join(
                [
                    &self.prefix,
                    &self.given,
                    &self.middle,
                    &self.surname,
                    &self.suffix,
                ],
                " ",
            )
        }
    }

    /// 排序键: 不含称谓与后缀, 按名或按姓开头; 没有名也没有姓时为空。
    /// 中文姓名与显示时一样姓在前且不加空格, 不随设置: 按名排的话 "张三" 会排到 "三" 下面。
    pub fn sort_key(&self, by_surname: bool) -> String {
        if !self.has_name() {
            return String::new();
        }
        let cjk = [&self.surname, &self.middle, &self.given];
        if cjk.iter().any(|v| super::contact::is_cjk(v)) {
            return join(cjk, "");
        }
        if by_surname {
            join([&self.surname, &self.given, &self.middle], " ")
        } else {
            join([&self.given, &self.middle, &self.surname], " ")
        }
    }
}

fn join<const N: usize>(parts: [&String; N], sep: &str) -> String {
    parts
        .iter()
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join(sep)
}

/// 全名是否只是把姓名组件换了个顺序: 词相同 (不计大小写、空格与逗号), 或去掉空白后与组件按某个顺序连起来一样
/// (中文姓名没有空格)。这样的全名多是别的客户端按自己的习惯生成的 (Exchange 导入的 "Nováková Jana"、
/// Outlook 的 "Nováková, Jana"), 显示时按设置重新组合; 不一样的才是用户起的显示名。
pub fn full_is_automatic(full: &str, components: &[&str]) -> bool {
    let full = full.trim();
    if full.is_empty() {
        return true;
    }
    let words = |s: &str| -> Vec<String> {
        let mut w: Vec<String> = s
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|w| !w.is_empty())
            .map(crate::gostrings::to_lower)
            .collect();
        w.sort();
        w
    };
    let parts: Vec<String> = components.iter().flat_map(|c| words(c)).collect::<Vec<_>>();
    if parts.is_empty() {
        return false;
    }
    let mut sorted = parts.clone();
    sorted.sort();
    if words(full) == sorted {
        return true;
    }
    let squeezed: String = full
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ',')
        .collect();
    let forward: String = components.iter().map(|c| c.trim()).collect();
    let backward: String = components.iter().rev().map(|c| c.trim()).collect();
    squeezed == forward || squeezed == backward
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(given: &str, surname: &str) -> NameParts {
        NameParts {
            given: given.into(),
            surname: surname.into(),
            ..NameParts::default()
        }
    }

    #[test]
    fn compose_orders() {
        let mut p = parts("Jana", "Nováková");
        assert_eq!(p.compose(false), "Jana Nováková");
        assert_eq!(p.compose(true), "Nováková Jana");
        p.prefix = "Ing.".into();
        p.suffix = "Ph.D.".into();
        p.middle = "Marie".into();
        assert_eq!(p.compose(false), "Ing. Jana Marie Nováková Ph.D.");
        assert_eq!(p.compose(true), "Ing. Nováková Jana Marie Ph.D.");
        assert_eq!(p.sort_key(true), "Nováková Jana Marie");
        assert_eq!(p.sort_key(false), "Jana Marie Nováková");
        assert_eq!(parts("三", "张").compose(false), "张三");
        // 中文姓名的排序键也是姓在前, 按名排序时不变。
        assert_eq!(parts("三", "张").sort_key(false), "张三");
        assert_eq!(parts("三", "张").sort_key(true), "张三");
        assert_eq!(parts("길동", "홍").compose(false), "홍길동");
        // 表情符号不算中日韩文字。
        assert_eq!(parts("Tom🎉", "Lee").compose(false), "Tom🎉 Lee");
        assert_eq!(parts("Tom🎉", "Lee").sort_key(true), "Lee Tom🎉");
        assert_eq!(parts("", "").compose(true), "");
        assert_eq!(parts("", "").sort_key(true), "");
    }

    #[test]
    fn push_joins_repeated_kinds() {
        let mut p = NameParts::default();
        for (k, v) in [
            ("surname", "Nováková"),
            ("surname2", "Malá"),
            ("given", "Jana"),
            ("separator", ", "),
            ("title", " "),
        ] {
            p.push(k, v);
        }
        assert_eq!(p, parts("Jana", "Nováková Malá"));
    }

    #[test]
    fn automatic_full_names() {
        let comps = ["Michaela", "Hernady"];
        assert!(full_is_automatic("Hernady Michaela", &comps));
        assert!(full_is_automatic("Michaela Hernady", &comps));
        assert!(full_is_automatic("hernady,  Michaela", &comps));
        assert!(full_is_automatic("", &comps));
        assert!(!full_is_automatic("Míša Hernady", &comps));
        assert!(!full_is_automatic("Michaela Hernady (Microsoft)", &comps));
        assert!(full_is_automatic(
            "Ing. Jana Nováková",
            &["Ing.", "Jana", "Nováková"]
        ));
        assert!(full_is_automatic("张三", &["三", "张"]));
        assert!(!full_is_automatic("Jana", &[]));
    }
}
