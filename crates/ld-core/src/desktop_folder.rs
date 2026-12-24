//! One data-directory action for the tray and the settings window.
use std::path::{Path, PathBuf};
use std::process::Command;

fn explorer_command(settings: &Path, system: Option<PathBuf>) -> Result<Command, &'static str> {
    let path = std::path::absolute(settings).map_err(|_| "无法确定设置文件的位置。")?;
    let dir = path
        .parent()
        .filter(|p| p.is_dir())
        .ok_or("数据目录尚未创建，请先保存设置。")?;
    let root = system
        .filter(|p| p.is_absolute())
        .ok_or("找不到系统目录。")?;
    let mut command = Command::new(root.join("explorer.exe"));
    command.arg(dir);
    Ok(command)
}

pub fn open(settings: &Path) -> Result<(), &'static str> {
    explorer_command(settings, std::env::var_os("SystemRoot").map(PathBuf::from))?
        .spawn()
        .map(|_| ())
        .map_err(|_| "无法启动资源管理器。")
}

#[test]
fn explorer_uses_the_selected_profile_as_one_argument_without_creating_it() {
    let root = std::env::temp_dir();
    let dir = root.join(format!(
        "词库 & 备份 {}",
        crate::utterance_store::next_uuid_hex()
    ));
    let settings = dir.join("settings.toml");
    let build = || explorer_command(&settings, Some(root.clone()));
    assert!(build().is_err());
    assert!(!dir.exists());
    std::fs::create_dir(&dir).unwrap();
    assert!(explorer_command(&settings, Some(PathBuf::from("relative"))).is_err());
    let command = build().unwrap();
    assert_eq!(command.get_program(), root.join("explorer.exe"));
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        vec![dir.as_os_str()]
    );
    std::fs::remove_dir(dir).unwrap();
}
