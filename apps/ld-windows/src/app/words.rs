//! An explicit shortcut authorizes one selected token, never background scraping.
use super::*;
use crate::input;
use ld_core::lexicon_store::is_short_word;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Remember,
    Temporary,
    Forget,
}
pub struct Receipt {
    action: Action,
    app: String,
    term: String,
    changed: bool,
}
type Reply = Result<Receipt, &'static str>;

pub fn shortcut_conflict(settings: &VoiceSettings) -> bool {
    std::iter::once(&settings.hotkey)
        .chain(settings.snippet_hotkey.iter())
        .any(|binding| matches!(binding.vk_code(), Some(0x74..=0x76)))
}
#[test]
fn word_shortcuts_yield_to_dictation_bindings() {
    use ld_core::hotkey_binding::DictationBinding;
    let mut settings = VoiceSettings::default();
    assert!(!shortcut_conflict(&settings));
    settings.snippet_hotkey = Some(DictationBinding::FunctionKey(6));
    assert!(shortcut_conflict(&settings));
    settings.snippet_hotkey = None;
    settings.hotkey = DictationBinding::FunctionKey(7);
    assert!(shortcut_conflict(&settings));
}

pub fn enabled(path: &Path) -> bool {
    ld_core::settings_write::read_boolean_setting(path, "word_shortcuts", false).unwrap_or(false)
}

fn read(
    action: Action,
    settings: &Path,
    target: FocusTarget,
    pid: u32,
    started: Instant,
    temporary: (String, Vec<(String, Instant)>),
) -> Reply {
    const STALE: &str = "选区已变化或无法确认，未保存";
    let valid = || {
        started.elapsed() < Duration::from_millis(1500)
            && input::focused_target() == Some(target)
            && win32::window_process_id(target.focus) == Some(pid)
            && !input::is_native_password_edit(target.focus)
    };
    if !valid() || !enabled(settings) {
        return Err(STALE);
    }
    let app = win32::foreground_process_name(target.active).map_err(|_| STALE)?;
    let db = LexiconDb::new(ld_core::lexicon_path(settings));
    if app.is_empty() || db.is_app_history_disabled(&app).unwrap_or(true) {
        return Err("当前应用未授权学习");
    }
    let get = || input::selected_word(target.focus, pid);
    if !valid() {
        return Err(STALE);
    }
    let term = get()
        .filter(|v| is_short_word(v))
        .ok_or("请在支持选区读取的窗口中选中一个 2–32 字的短词")?;
    if !valid() || get().as_ref() != Some(&term) || !valid() || !enabled(settings) {
        return Err(STALE);
    }
    let only_temporary = action == Action::Forget
        && app == temporary.0
        && temporary
            .1
            .iter()
            .any(|(s, end)| *s == term && *end > Instant::now());
    let mut changed = !only_temporary
        && action != Action::Temporary
        && db
            .selected_word(&term, &app, action == Action::Forget)
            .map_err(|_| "词库写入失败")?;
    if !only_temporary
        && !changed
        && action == Action::Forget
        && ld_core::settings_write::read_learning_enabled(settings).unwrap_or(false)
    {
        changed = db.undo_auto_word(&term, &app).map_err(|_| "撤销失败")?;
    }
    Ok(Receipt {
        action,
        app,
        term,
        changed,
    })
}

#[derive(Default)]
pub struct Words {
    busy: bool,
    app: String,
    terms: Vec<(String, Instant)>,
}
impl Words {
    pub fn start(&mut self, action: Action, settings: PathBuf, ui: mpsc::Sender<UiEvent>) {
        if self.busy {
            return;
        }
        let Some(target) = input::focused_target() else {
            return;
        };
        let Some(pid) = win32::window_process_id(target.focus) else {
            return;
        };
        let started = Instant::now();
        self.busy = true;
        let temporary = (self.app.clone(), self.terms.clone());
        thread::spawn(move || {
            let result = read(action, &settings, target, pid, started, temporary);
            let _ = ui.send(UiEvent::WordResult(result));
        });
    }
    pub fn complete(&mut self, result: Reply, now: Instant) -> &'static str {
        self.busy = false;
        let Receipt {
            action,
            app,
            term,
            changed,
        } = match result {
            Ok(r) => r,
            Err(e) => return e,
        };
        self.terms.retain(|(t, _)| t != &term);
        match action {
            Action::Temporary => {
                if self.app != app {
                    self.terms.clear();
                    self.app = app;
                }
                self.terms
                    .insert(0, (term, now + Duration::from_secs(1800)));
                self.terms.truncate(8);
                "已加入当前应用的临时词，最长保留 30 分钟"
            }
            Action::Forget if changed => "已移除快捷词或撤销自动学习",
            Action::Forget => "已检查临时词，未删除个人词库中的其他词条",
            Action::Remember if changed => "已加入个人词库，下一次听写可用",
            Action::Remember => "已有同名词条，未覆盖",
        }
    }
    pub fn expire(&mut self, enabled: bool, now: Instant) {
        self.terms.retain(|(_, end)| enabled && *end > now);
        if self.terms.is_empty() {
            self.app.clear();
        }
    }
    pub fn active(&mut self, app: &str, now: Instant) -> Vec<String> {
        if app != self.app {
            self.terms.clear();
        }
        self.terms.retain(|(_, end)| *end > now);
        self.terms.iter().map(|(s, _)| s.clone()).collect()
    }
}
#[test]
fn selected_temporary_words_expire_and_do_not_cross_apps() {
    let mut words = Words::default();
    let now = Instant::now();
    let put = |w: &mut Words| {
        w.complete(
            Ok(Receipt {
                action: Action::Temporary,
                app: "a".into(),
                term: "Silero".into(),
                changed: false,
            }),
            now,
        );
    };
    put(&mut words);
    put(&mut words);
    assert_eq!(words.active("a", now), ["Silero"]);
    assert!(words
        .active("a", now + Duration::from_secs(1800))
        .is_empty());
    put(&mut words);
    assert!(words.active("b", now).is_empty());
    assert!(words.active("a", now).is_empty());
}
