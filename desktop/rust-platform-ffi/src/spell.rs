//! Windows 拼写检查 API (spellcheck.h, Windows 8 起) 的 COM 调用。
//!
//! 检查器在一条专用的系统线程上创建, 也只在该线程上使用 (该线程初始化了 COM, 见 [`Engine::start`]);
//! 其它线程把任务经通道交给它, 同步等结果。COM 接口不跨线程, 所以对外只给拥有所有权的数据。

use std::collections::HashMap;
use std::fmt;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Sender};

use windows::Win32::Foundation::{E_FAIL, S_FALSE};
use windows::Win32::Globalization::{
    ISpellChecker, ISpellCheckerFactory, ISpellingError, SpellCheckerFactory,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    IEnumString,
};
use windows::core::{HRESULT, PCWSTR, PWSTR};

/// 一次 COM 调用失败: 哪一步、返回的 HRESULT。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComError {
    pub op: &'static str,
    pub hresult: i32,
}

impl ComError {
    fn new(op: &'static str, hr: HRESULT) -> Self {
        Self { op, hresult: hr.0 }
    }

    fn from_error(op: &'static str, err: &windows::core::Error) -> Self {
        Self::new(op, err.code())
    }
}

impl fmt::Display for ComError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 与 Go 版相同: `<操作>: HRESULT 0x8007000E`。
        write!(f, "{}: HRESULT 0x{:08X}", self.op, self.hresult as u32)
    }
}

impl std::error::Error for ComError {}

/// 检查器报的一处错误 (ISpellingError)。位置以 UTF-16 码元计。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpellingError {
    pub start: u32,
    pub length: u32,
    /// CORRECTIVE_ACTION: 0 无, 1 要建议, 2 替换为 `replacement`, 3 删除。
    pub action: i32,
    pub replacement: String,
}

type Job = Box<dyn FnOnce(&mut Engine) + Send>;

/// COM 线程的任务通道。线程起不来时为 None。
static JOBS: OnceLock<Option<Sender<Job>>> = OnceLock::new();

/// 在 COM 线程上执行 `f` 并等它的结果。
fn run<T: Send + 'static>(
    f: impl FnOnce(&mut Engine) -> T + Send + 'static,
) -> Result<T, ComError> {
    let thread_gone = ComError::new("spell checker thread", E_FAIL);
    let jobs = JOBS.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("spellcheck-com".to_owned())
            .spawn(move || {
                let mut engine = Engine::start();
                for job in rx {
                    job(&mut engine);
                }
            })
            .ok()
            .map(|_| tx)
    });
    let Some(jobs) = jobs else {
        return Err(thread_gone);
    };
    let (tx, rx) = mpsc::sync_channel(1);
    jobs.send(Box::new(move |engine| {
        let _ = tx.send(f(engine));
    }))
    .map_err(|_| thread_gone)?;
    rx.recv().map_err(|_| thread_gone)
}

/// COM 线程上的状态: 工厂与按语言缓存的检查器 (Windows 没有该语言时缓存 None)。
struct Engine {
    factory: Result<ISpellCheckerFactory, ComError>,
    checkers: HashMap<String, Option<ISpellChecker>>,
}

impl Engine {
    /// 在当前 (专用) 线程上初始化 COM 并创建检查器工厂。线程跟进程同生共死, 不反初始化。
    fn start() -> Self {
        // SAFETY: 当前线程是本模块刚建的专用线程, 之前没有初始化过 COM; 保留参数按要求传空。
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let factory = if hr.is_err() {
            Err(ComError::new("CoInitializeEx", hr))
        } else {
            // SAFETY: 本线程已初始化 COM; CLSID 与接口类型配对 (SpellCheckerFactory 实现 ISpellCheckerFactory),
            // 不聚合 (外部 IUnknown 为空)。
            unsafe {
                CoCreateInstance::<_, ISpellCheckerFactory>(
                    &SpellCheckerFactory,
                    None,
                    CLSCTX_INPROC_SERVER,
                )
            }
            .map_err(|e| ComError::from_error("create spell checker factory", &e))
        };
        Self {
            factory,
            checkers: HashMap::new(),
        }
    }

    fn factory(&self) -> Result<&ISpellCheckerFactory, ComError> {
        self.factory.as_ref().map_err(|e| *e)
    }

    /// 某种语言的检查器, Windows 没有该语言时为 None。
    fn checker(&mut self, lang: &str) -> Result<Option<ISpellChecker>, ComError> {
        if let Some(c) = self.checkers.get(lang) {
            return Ok(c.clone());
        }
        let factory = self.factory()?;
        let tag = wide(lang);
        // SAFETY: `tag` 是以 NUL 结尾的 UTF-16, 在调用期间一直存活; 工厂在本线程创建并只在本线程使用。
        let c = unsafe { factory.CreateSpellChecker(PCWSTR::from_raw(tag.as_ptr())) }.ok();
        self.checkers.insert(lang.to_owned(), c.clone());
        Ok(c)
    }
}

/// 以 NUL 结尾的 UTF-16。文字里的 NUL 换成空格, 否则 API 只看到第一个 NUL 之前的部分,
/// 位置也与编辑器对不上。
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16()
        .map(|c| if c == 0 { u16::from(b' ') } else { c })
        .chain(std::iter::once(0))
        .collect()
}

/// 复制 API 分配的字符串并释放它。
///
/// # Safety
///
/// `p` 为空, 或是 API 用 CoTaskMemAlloc 分配、以 NUL 结尾、所有权已交给调用方的字符串;
/// 调用之后不能再使用 `p`。
unsafe fn take_string(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: 按函数前提, `p` 指向有效的、以 NUL 结尾的 UTF-16 串。
    let s = String::from_utf16_lossy(unsafe { p.as_wide() });
    // SAFETY: 按函数前提, `p` 由 CoTaskMemAlloc 分配且归我们所有, 之后不再使用。
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    s
}

/// 读完一个 IEnumString (最多 `limit` 条, 0 为不限)。接口在离开作用域时释放。
fn read_enum_string(list: &IEnumString, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    while limit == 0 || out.len() < limit {
        let mut item = [PWSTR::null()];
        let mut fetched = 0u32;
        // SAFETY: `item` 有一个位置, 与请求的条数相同; `fetched` 在调用期间有效。
        let hr = unsafe { list.Next(&mut item, Some(&mut fetched)) };
        if hr.is_err() || hr == S_FALSE || fetched == 0 {
            break;
        }
        // SAFETY: Next 成功取到一条时, 字符串由枚举器用 CoTaskMemAlloc 分配并交给调用方。
        out.push(unsafe { take_string(item[0]) });
    }
    out
}

/// 拼写检查 API 能不能用 (COM 初始化与创建工厂都成功)。
pub fn supported() -> bool {
    run(|e| e.factory.is_ok()).unwrap_or(false)
}

/// Windows 能检查的语言, 为 BCP 47 标记 ("cs-CZ", "en-US")。
pub fn languages() -> Result<Vec<String>, ComError> {
    run(|e| {
        let factory = e.factory()?;
        // SAFETY: 工厂在本线程创建并只在本线程使用。
        let list = unsafe { factory.SupportedLanguages() }
            .map_err(|err| ComError::from_error("supported languages", &err))?;
        Ok(read_enum_string(&list, 0))
    })?
}

/// 按每种语言分别检查同一段文字, 返回各语言的错误 (Windows 检查不了的语言跳过)。
pub fn check(text: &str, langs: &[String]) -> Result<Vec<Vec<SpellingError>>, ComError> {
    let text = wide(text);
    let langs = langs.to_vec();
    run(move |e| {
        // 与 Go 版相同: 工厂不可用时即使没有语言也报错。
        e.factory()?;
        let mut per_lang = Vec::new();
        for lang in &langs {
            let Some(c) = e.checker(lang)? else {
                continue;
            };
            per_lang.push(check_one(&c, &text)?);
        }
        Ok(per_lang)
    })?
}

fn check_one(c: &ISpellChecker, text: &[u16]) -> Result<Vec<SpellingError>, ComError> {
    // SAFETY: `text` 以 NUL 结尾并在调用期间存活; 检查器在本线程创建并只在本线程使用。
    let list = unsafe { c.Check(PCWSTR::from_raw(text.as_ptr())) }
        .map_err(|err| ComError::from_error("check", &err))?;
    let mut out = Vec::new();
    loop {
        let mut item: Option<ISpellingError> = None;
        // SAFETY: `item` 在调用期间有效, 成功时由枚举器写入一个带引用计数的接口。
        let hr = unsafe { list.Next(&mut item) };
        if hr.is_err() || hr == S_FALSE {
            break;
        }
        let Some(item) = item else {
            break;
        };
        // 与 Go 版相同, 单项读取失败按零值处理。
        // SAFETY: 以下几个读取只取值, 接口由 `item` 持有。
        let start = unsafe { item.StartIndex() }.unwrap_or(0);
        // SAFETY: 同上。
        let length = unsafe { item.Length() }.unwrap_or(0);
        // SAFETY: 同上。
        let action = unsafe { item.CorrectiveAction() }.map_or(0, |a| a.0);
        // SAFETY: Replacement 返回的字符串由 CoTaskMemAlloc 分配并交给调用方, take_string 负责释放。
        let replacement = unsafe { item.Replacement() }
            .map(|p| unsafe { take_string(p) })
            .unwrap_or_default();
        out.push(SpellingError {
            start,
            length,
            action,
            replacement,
        });
    }
    Ok(out)
}

/// 一个词在每种语言里的改法 (各最多 `limit` 条), 词在某种语言里正确时该语言不出现在结果里。
pub fn suggest(word: &str, langs: &[String], limit: usize) -> Result<Vec<Vec<String>>, ComError> {
    let word = wide(word);
    let langs = langs.to_vec();
    run(move |e| {
        // 与 Go 版相同: 工厂不可用时即使没有语言也报错。
        e.factory()?;
        let mut per_lang = Vec::new();
        for lang in &langs {
            let Some(c) = e.checker(lang)? else {
                continue;
            };
            // SAFETY: `word` 以 NUL 结尾并在调用期间存活; 检查器只在本线程使用。
            // S_FALSE 且没有列表: 这个词在该语言里是对的, 跳过。
            let Ok(list) = (unsafe { c.Suggest(PCWSTR::from_raw(word.as_ptr())) }) else {
                continue;
            };
            per_lang.push(read_enum_string(&list, limit));
        }
        Ok(per_lang)
    })?
}

/// 把词加进用户 Windows 里每种语言的词典 (与其他程序共用)。
pub fn add(word: &str, langs: &[String]) -> Result<(), ComError> {
    each_checker(word, langs, Action::Add)
}

/// 在程序退出前认可这个词。
pub fn ignore(word: &str, langs: &[String]) -> Result<(), ComError> {
    each_checker(word, langs, Action::Ignore)
}

#[derive(Clone, Copy)]
enum Action {
    Add,
    Ignore,
}

/// 对每种语言的检查器执行一次; 有失败时报最后一个失败, 其余语言照常执行 (同 Go 版)。
fn each_checker(word: &str, langs: &[String], action: Action) -> Result<(), ComError> {
    let word = wide(word);
    let langs = langs.to_vec();
    run(move |e| {
        e.factory()?;
        let mut result = Ok(());
        for lang in &langs {
            let Some(c) = e.checker(lang)? else {
                continue;
            };
            let p = PCWSTR::from_raw(word.as_ptr());
            // SAFETY: `word` 以 NUL 结尾并在调用期间存活; 检查器只在本线程使用。
            let r = unsafe {
                match action {
                    Action::Add => c.Add(p),
                    Action::Ignore => c.Ignore(p),
                }
            };
            if let Err(err) = r {
                result = Err(ComError::from_error("update dictionary", &err));
            }
        }
        result
    })?
}
