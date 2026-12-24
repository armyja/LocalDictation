//! Pure specification of the tray context menu: item order, IDs, texts and
//! the WM_COMMAND → command mapping shared by the menu builder
//! (`win32::show_menu`) and the command dispatcher (`win32::window_proc`).
//!
//! Keeping the specification as plain data (instead of inline `AppendMenuW`
//! calls plus a separate `match`) makes the two failure modes W3 observed on
//! the 2026-12-08 release build structurally testable on any host:
//!
//! * a menu item going missing (the release menu showed only 取消听写 /
//!   以管理员身份重新启动 / 退出 LocalDictation — no 设置);
//! * the ID mapping disconnecting (an item whose ID no command handles, or a
//!   handled ID no item carries — the click would silently do nothing).
//!
//! This module is host-independent (no Win32 FFI), so the regression tests
//! run on Mac; the Windows binary only consumes the specification.

/// Menu item IDs. Kept as the single source of truth for both the menu
/// builder and the WM_COMMAND dispatcher.
pub const ID_TRAY_CANCEL: usize = 101;
pub const ID_TRAY_ADMIN: usize = 102;
pub const ID_TRAY_EXIT: usize = 103;
pub const ID_TRAY_SETTINGS: usize = 104;
pub const ID_TRAY_MODE: usize = 105;
pub const ID_TRAY_DATA: usize = 106;

/// One tray menu row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrayMenuItem {
    /// WM_COMMAND identifier; `0` for the separator row.
    pub id: usize,
    /// Display text (UTF-8; the Windows builder widens it at show time).
    pub text: &'static str,
    /// Separator row (`MF_SEPARATOR`): no ID, no command.
    pub separator: bool,
}

/// The commands the tray menu can issue — each maps 1:1 to a `UiEvent`
/// handled by the main loop (`Cancel` / `OpenSettings` / `Admin` / `Exit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    Cancel,
    Settings,
    SwitchMode,
    DataFolder,
    Admin,
    Exit,
}

/// The tray menu specification in display order (W2's expected layout):
/// Keep cancel and settings first, followed by quick actions and lifecycle controls.
pub fn tray_menu_items() -> Vec<TrayMenuItem> {
    vec![
        TrayMenuItem {
            id: ID_TRAY_CANCEL,
            text: "取消听写",
            separator: false,
        },
        TrayMenuItem {
            id: ID_TRAY_SETTINGS,
            text: "设置",
            separator: false,
        },
        TrayMenuItem {
            id: ID_TRAY_MODE,
            text: "切换录音方式",
            separator: false,
        },
        TrayMenuItem {
            id: ID_TRAY_DATA,
            text: "打开数据目录",
            separator: false,
        },
        TrayMenuItem {
            id: ID_TRAY_ADMIN,
            text: "以管理员身份重新启动",
            separator: false,
        },
        TrayMenuItem {
            id: 0,
            text: "",
            separator: true,
        },
        TrayMenuItem {
            id: ID_TRAY_EXIT,
            text: "退出 LocalDictation",
            separator: false,
        },
    ]
}

/// Map a WM_COMMAND identifier to its tray command; `None` for anything the
/// tray does not own (including the separator's ID `0`).
pub fn tray_command(id: usize) -> Option<TrayCommand> {
    match id {
        ID_TRAY_CANCEL => Some(TrayCommand::Cancel),
        ID_TRAY_SETTINGS => Some(TrayCommand::Settings),
        ID_TRAY_MODE => Some(TrayCommand::SwitchMode),
        ID_TRAY_DATA => Some(TrayCommand::DataFolder),
        ID_TRAY_ADMIN => Some(TrayCommand::Admin),
        ID_TRAY_EXIT => Some(TrayCommand::Exit),
        _ => None,
    }
}

/// Tray callback events that open the context menu.
///
/// The shell delivers a right-click as *both* `WM_RBUTTONDOWN` (0x0204) and
/// `WM_RBUTTONUP` (0x0205). Opening the modal menu on the down message made
/// one physical right-click queue two opens: the first menu dismissed, then
/// the queued up-message reopened it — under CUA/native automation the menu
/// read as absent or flickering (gate5 acceptance, 2026-12-09). The menu now
/// opens once, on release, plus the context-menu message (0x007B).
pub fn tray_menu_event(event: u32) -> bool {
    event == 0x0205 || event == 0x007B
}

/// Short instance/build tag derived from the executable path, appended to the
/// tray tooltip so a tester can tell which running instance an icon belongs
/// to when several LocalDictation instances are alive (the 2026-12-08 W3
/// acceptance had three `ld-windows.exe` processes and three tray icons).
///
/// Recognises the cargo layout `…/<target>/<profile>/{debug,release}/<exe>`
/// and returns `<profile>` (e.g. `gate2`, `canonical-gate`); anything else
/// (flat install dirs, deep paths without a debug/release leaf) yields `None`
/// and the tooltip simply omits the tag.
pub fn tray_profile_tag(exe_path: &std::path::Path) -> Option<String> {
    let mut parts = exe_path.components().rev();
    let _file_name = parts.next()?;
    let build_kind = parts.next()?;
    if !matches!(build_kind.as_os_str().to_str()?, "debug" | "release") {
        return None;
    }
    let profile = parts.next()?;
    let tag = profile.as_os_str().to_str()?;
    if tag.is_empty() || tag.chars().count() > 32 {
        return None;
    }
    Some(tag.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: usize, text: &'static str) -> TrayMenuItem {
        TrayMenuItem {
            id,
            text,
            separator: false,
        }
    }

    #[test]
    fn tray_menu_has_settings_in_the_expected_order() {
        // Regression for the W3 release observation: the right-click menu
        // showed 取消听写 / 以管理员身份重新启动 / 退出 LocalDictation with
        // 设置 missing. Pin the exact item list, order, IDs and texts.
        assert_eq!(
            tray_menu_items(),
            vec![
                item(ID_TRAY_CANCEL, "取消听写"),
                item(ID_TRAY_SETTINGS, "设置"),
                item(ID_TRAY_MODE, "切换录音方式"),
                item(ID_TRAY_DATA, "打开数据目录"),
                item(ID_TRAY_ADMIN, "以管理员身份重新启动"),
                TrayMenuItem {
                    id: 0,
                    text: "",
                    separator: true,
                },
                item(ID_TRAY_EXIT, "退出 LocalDictation"),
            ]
        );
        // The 设置 item specifically must exist and sit at position 2.
        let items = tray_menu_items();
        assert!(items
            .iter()
            .any(|entry| entry.text == "设置" && !entry.separator));
        assert_eq!(items[1].text, "设置");
    }

    #[test]
    fn menu_ids_and_commands_are_bidirectionally_connected() {
        let items = tray_menu_items();
        let item_ids: Vec<usize> = items
            .iter()
            .filter(|entry| !entry.separator)
            .map(|entry| entry.id)
            .collect();
        // Every menu item maps to a command…
        for id in &item_ids {
            assert!(
                tray_command(*id).is_some(),
                "menu item {id} has no command mapping"
            );
        }
        // …and every command is carried by exactly one menu item (no handled
        // ID missing from the menu — the reverse disconnect).
        for command in [
            TrayCommand::Cancel,
            TrayCommand::Settings,
            TrayCommand::SwitchMode,
            TrayCommand::DataFolder,
            TrayCommand::Admin,
            TrayCommand::Exit,
        ] {
            let id = match command {
                TrayCommand::Cancel => ID_TRAY_CANCEL,
                TrayCommand::Settings => ID_TRAY_SETTINGS,
                TrayCommand::SwitchMode => ID_TRAY_MODE,
                TrayCommand::DataFolder => ID_TRAY_DATA,
                TrayCommand::Admin => ID_TRAY_ADMIN,
                TrayCommand::Exit => ID_TRAY_EXIT,
            };
            assert!(
                item_ids.contains(&id),
                "command {command:?} (id {id}) has no menu item"
            );
        }
        assert_eq!(item_ids.len(), 6);
    }

    #[test]
    fn menu_item_ids_are_unique() {
        let items = tray_menu_items();
        let mut ids: Vec<usize> = items.iter().map(|entry| entry.id).collect();
        let total = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), total);
    }

    #[test]
    fn menu_opens_on_release_only_not_on_button_down() {
        assert!(tray_menu_event(0x0205)); // WM_RBUTTONUP
        assert!(tray_menu_event(0x007B)); // context-menu message
                                          // Right-button down must not open a second menu for the same click.
        assert!(!tray_menu_event(0x0204));
        // Left / double / middle clicks never open the tray menu.
        for event in [0x0201u32, 0x0202, 0x0203, 0x0206, 0x0207, 0x0000] {
            assert!(!tray_menu_event(event), "event {event:#x}");
        }
    }

    #[test]
    fn profile_tag_extracts_the_cargo_profile_for_the_tooltip() {
        use std::path::Path;
        assert_eq!(
            tray_profile_tag(Path::new(
                "D:/project/x/target/gate2/release/ld-windows.exe"
            )),
            Some("gate2".to_string())
        );
        assert_eq!(
            tray_profile_tag(Path::new(
                "D:/project/x/target/canonical-gate/debug/ld-settings.exe"
            )),
            Some("canonical-gate".to_string())
        );
    }

    #[test]
    fn profile_tag_is_none_without_a_target_layout() {
        use std::path::Path;
        // Flat install dir: no debug/release leaf under the tag candidate.
        assert_eq!(tray_profile_tag(Path::new("C:/tools/ld-windows.exe")), None);
        // `target` itself as the build-kind slot is not a profile.
        assert_eq!(
            tray_profile_tag(Path::new("/repo/target/ld-windows.exe")),
            None
        );
        // Empty path segments collapse in `components()`, so the tag falls
        // back to the next real component.
        assert_eq!(
            tray_profile_tag(Path::new("/t//release/ld-windows.exe")),
            Some("t".to_string())
        );
        // Over-long profile names are rejected.
        let long = "x".repeat(33);
        assert_eq!(
            tray_profile_tag(Path::new(&format!("/t/{long}/release/ld-windows.exe"))),
            None
        );
    }

    #[test]
    fn ids_without_a_command_map_to_none() {
        // The separator ID and unknown IDs must not trigger anything.
        assert_eq!(tray_command(0), None);
        assert_eq!(tray_command(1), None);
        assert_eq!(tray_command(999), None);
        // Every mapped ID round-trips to the expected command.
        assert_eq!(tray_command(ID_TRAY_CANCEL), Some(TrayCommand::Cancel));
        assert_eq!(tray_command(ID_TRAY_SETTINGS), Some(TrayCommand::Settings));
        assert_eq!(tray_command(ID_TRAY_ADMIN), Some(TrayCommand::Admin));
        assert_eq!(tray_command(ID_TRAY_EXIT), Some(TrayCommand::Exit));
    }
}

/// Only offer a mode switch at a session boundary.
pub fn mode_action(
    s: ld_core::desktop_status::Status,
) -> Option<(ld_core::voice_settings::DictationMode, &'static str)> {
    use ld_core::voice_settings::DictationMode::{Hold, Toggle};
    if s.phase != ld_core::desktop_status::Phase::Ready {
        return None;
    }
    Some(match s.mode {
        Hold => (Toggle, "切换为按一次开始"),
        Toggle => (Hold, "切换为按住说话"),
    })
}
#[test]
fn only_idle_menu_can_switch_mode() {
    use ld_core::{
        desktop_status::{Phase, Status},
        voice_settings::DictationMode::*,
    };
    let mut s = Status {
        phase: Phase::Ready,
        binding: Default::default(),
        mode: Hold,
        listening: None,
    };
    assert_eq!(mode_action(s).unwrap().0, Toggle);
    s.mode = Toggle;
    assert_eq!(mode_action(s).unwrap().0, Hold);
    for phase in [
        Phase::Recording,
        Phase::Finishing,
        Phase::Loading,
        Phase::Unavailable,
    ] {
        s.phase = phase;
        assert_eq!(mode_action(s), None);
    }
}
