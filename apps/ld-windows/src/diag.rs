//! One-line, non-sensitive runtime diagnostics for the dictation-key chain.
//!
//! gate6/gate7 acceptance showed "saved F9 in the GUI, runtime still MOUSE5"
//! without any log to say which link broke (settings reload vs. hook
//! delivery). These lines go to stdout/stderr, which the Windows gate already
//! redirects to a file, so a Tester can classify a failure from the existing
//! log alone:
//!
//! * no `diag startup` line → the binary never reached hook setup;
//! * `diag startup` with the wrong `binding=` → link A (settings read) broke;
//! * `binding=` correct but no `diag reload` after a GUI save → link A
//!   (mtime watch) broke;
//! * `diag reload` present but no `diag hook installed` → link B install broke;
//! * `diag hook installed` but no `diag key hook down/up` on hold → link B
//!   delivery (WH_KEYBOARD_LL) broke;
//! * key hook lines present but no 「正在收听」 → the main loop / model-ready
//!   gate rejected the start (check the 「暂时无法听写」 bubble).
//!
//! Nothing here contains audio, transcript or credential content.

pub fn startup_line(settings_path: &str, binding: &str, hook: &str) -> String {
    format!("ld-windows: diag startup settings={settings_path} binding={binding} hook={hook}")
}

pub fn reload_line(from: &str, to: &str) -> String {
    format!("ld-windows: diag reload {from} -> {to}")
}

pub fn hook_installed_line(binding: &str, thread: u32) -> String {
    format!("ld-windows: diag hook installed binding={binding} thread={thread}")
}

pub fn hook_failed_line(hook: &str, error: &str) -> String {
    format!("ld-windows: diag hook failed {hook}: {error}")
}

pub fn key_match_line(down: bool, vk: u32) -> String {
    let direction = if down { "down" } else { "up" };
    format!("ld-windows: diag key hook {direction} vk={vk:#x}")
}

pub fn mouse_match_line(down: bool, button: u32) -> String {
    let direction = if down { "down" } else { "up" };
    format!("ld-windows: diag mouse hook {direction} button={button}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_lines_are_single_line_and_name_the_link_they_prove() {
        assert_eq!(
            startup_line("C:/x/settings.toml", "F9", "WH_KEYBOARD_LL"),
            "ld-windows: diag startup settings=C:/x/settings.toml binding=F9 hook=WH_KEYBOARD_LL"
        );
        assert_eq!(
            reload_line("MOUSE5", "F9"),
            "ld-windows: diag reload MOUSE5 -> F9"
        );
        assert_eq!(
            hook_installed_line("F9", 42),
            "ld-windows: diag hook installed binding=F9 thread=42"
        );
        assert_eq!(
            hook_failed_line("WH_KEYBOARD_LL", "error 5"),
            "ld-windows: diag hook failed WH_KEYBOARD_LL: error 5"
        );
        assert_eq!(
            key_match_line(true, 0x78),
            "ld-windows: diag key hook down vk=0x78"
        );
        assert_eq!(
            key_match_line(false, 0x78),
            "ld-windows: diag key hook up vk=0x78"
        );
        assert_eq!(
            mouse_match_line(true, 2),
            "ld-windows: diag mouse hook down button=2"
        );
        assert_eq!(
            mouse_match_line(false, 1),
            "ld-windows: diag mouse hook up button=1"
        );
        for line in [
            startup_line("/s", "F9", "h"),
            reload_line("a", "b"),
            hook_installed_line("F9", 1),
            hook_failed_line("h", "e"),
            key_match_line(true, 1),
            mouse_match_line(true, 1),
        ] {
            assert!(
                !line.contains('\n'),
                "diagnostic line must stay on one line"
            );
        }
    }
}
