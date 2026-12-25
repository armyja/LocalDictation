//! Command-line settings entry that bypasses the tray menu.
//!
//! `ld-windows.exe --open-settings` launches the sibling `ld-settings.exe`
//! from the same directory and lets this invocation exit, so acceptance and
//! daily use do not depend on Win11 tray / native `#32768` menu automation.
//! The flag is recognised before model loading, hook installation and tray
//! creation; it never starts a second resident dictation instance and never
//! requires a model directory. The sibling lookup and its error messages are
//! the ones the tray「设置」already uses (`win32::launch_settings`), never a
//! PATH search.

pub const OPEN_SETTINGS_FLAG: &str = "--open-settings";

/// Split argv into `(open-settings requested?, remaining args)`.
///
/// Every occurrence of the flag is removed and everything else is preserved
/// verbatim, so the entry still works when combined with existing or unknown
/// arguments; the caller reports the ignored remainder. Without the flag the
/// argument list is unchanged and the existing parser keeps full control
/// (including its unknown-option error), which keeps prior behaviour intact.
pub fn split_open_settings(args: impl IntoIterator<Item = String>) -> (bool, Vec<String>) {
    let mut requested = false;
    let mut remaining = Vec::new();
    for arg in args {
        if arg == OPEN_SETTINGS_FLAG {
            requested = true;
        } else {
            remaining.push(arg);
        }
    }
    (requested, remaining)
}

/// Exit code and user-facing message for the CLI settings entry: `0` with a
/// confirmation on success, `1` with the launch failure verbatim otherwise.
pub fn open_settings_result(result: Result<(), String>) -> (i32, String) {
    match result {
        Ok(()) => (0, "设置已打开：同目录 ld-settings.exe".to_string()),
        Err(error) => (1, format!("打开设置失败：{error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_is_recognised_alone_and_when_combined_with_other_args() {
        assert_eq!(
            split_open_settings(["--open-settings".to_string()].into_iter()),
            (true, vec![])
        );
        let (requested, remaining) =
            split_open_settings(["--open-settings", "--bogus"].into_iter().map(String::from));
        assert!(requested);
        assert_eq!(remaining, vec!["--bogus".to_string()]);
        let (requested, remaining) = split_open_settings(
            ["--model-dir", "C:/m", "--open-settings", "--open-settings"]
                .into_iter()
                .map(String::from),
        );
        assert!(requested);
        assert_eq!(
            remaining,
            vec!["--model-dir".to_string(), "C:/m".to_string()]
        );
    }

    #[test]
    fn without_the_flag_the_argument_list_is_unchanged() {
        assert_eq!(
            split_open_settings(["--model-dir", "C:/m"].into_iter().map(String::from)),
            (false, vec!["--model-dir".to_string(), "C:/m".to_string()])
        );
        assert_eq!(
            split_open_settings(Vec::<String>::new().into_iter()),
            (false, vec![])
        );
    }

    #[test]
    fn result_codes_and_messages_distinguish_success_from_missing_sibling() {
        assert_eq!(
            open_settings_result(Ok(())),
            (0, "设置已打开：同目录 ld-settings.exe".to_string())
        );
        let (code, message) =
            open_settings_result(Err("未找到设置程序：D:/x/ld-settings.exe".to_string()));
        assert_eq!(code, 1);
        assert!(message.contains("打开设置失败"), "{message}");
        assert!(message.contains("ld-settings.exe"), "{message}");
    }
}
