//! Pure protocol and instance-selection logic for the Debug recording-control
//! CLI channel (`--test-recording-start` / `--test-recording-stop`).
//!
//! The Windows-side pipe plumbing lives in `control_ipc`; everything here is
//! plain std so the protocol, the flag splitting and the unique-instance
//! selection are unit-testable on any host.
//!
//! Semantics are defined by reusing the hot-key machine: `start` injects
//! `HotkeyEvent::TriggerDown` and `stop` injects `HotkeyEvent::TriggerUp`, so
//! a repeated start while recording/finalizing and a stop without a session
//! are ignored by `HoldHotkeyMachine` exactly like the physical key.

use std::path::{Path, PathBuf};

/// Named pipe owned by the single resident Debug instance.
pub const CONTROL_PIPE_NAME: &str = "\\\\.\\pipe\\LocalDictation.Control.v1";

/// One-shot client flags. Debug builds only; release rejects them.
pub const TEST_RECORDING_START_FLAG: &str = "--test-recording-start";
pub const TEST_RECORDING_STOP_FLAG: &str = "--test-recording-stop";
/// Debug-only deterministic correction-bar acceptance entry (gate23): injects
/// the fixed fixture through the production final-commit → suggestion → spawn
/// path without ASR. Release rejects every control flag, so this stays
/// Debug-only without touching release behaviour.
pub const TEST_CORR_FIXTURE_FLAG: &str = "--test-corr-fixture";
/// gate61: Debug-only deterministic apply for the pending synthetic
/// fixture correction (preset candidate, `remember=false`). Carries no
/// expectation or payload flags by design: the client names nothing.
pub const TEST_CORR_APPLY_FLAG: &str = "--test-corr-apply";
pub const TEST_INSERT_FIXTURE_FLAG: &str = "--test-insert-fixture";
pub const TEST_INSERT_DRY_FLAG: &str = "--test-insert-dry";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlCommand {
    Start,
    Stop,
    CorrFixture,
    /// gate61: deterministic preset apply for the pending fixture
    /// correction; the wire form carries no words, window, or expectation.
    CorrApplyFixture,
    /// gate52: insert-only synthetic entry - same normal commit and preflight
    /// path, no correction bar, no seeding.
    InsertFixture,
    /// gate54: dry verification - runs the full preflight and child-focus
    /// verdicts without writing anything, for guardrail checks.
    InsertDry,
}

impl ControlCommand {
    pub fn as_text(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::CorrFixture => "corr",
            Self::CorrApplyFixture => "corr-apply",
            Self::InsertFixture => "insert",
            Self::InsertDry => "dry",
        }
    }
}

/// Pulls the first control flag out of the argument list; a second occurrence
/// of either flag stays in the remaining arguments verbatim.
/// gate35: the fixture's intended-target expectation, parsed from the
/// remaining control args (`--test-target-class=<class>`,
/// `--test-target-pid=<pid>`). Names and numbers only.
/// gate54: strict expectation parse for commands that carry expectations.
/// An explicitly provided restriction with a missing or invalid value errors
/// instead of degrading to "no expectation" injection.
pub fn parse_test_target_expectation_strict(
    remaining: &[String],
) -> Result<(Option<String>, Option<u32>, Option<String>, bool), String> {
    let mut class = None;
    let mut pid = None;
    let mut focus_id = None;
    let mut any = false;
    for arg in remaining {
        if let Some(value) = arg.strip_prefix("--test-target-class=") {
            any = true;
            if value.is_empty() {
                return Err("期望类名为空：--test-target-class= 需非空值".to_string());
            }
            class = Some(value.to_string());
        } else if let Some(value) = arg.strip_prefix("--test-target-pid=") {
            any = true;
            match value.parse::<u32>() {
                Ok(parsed) => pid = Some(parsed),
                Err(_) => return Err(format!("期望 PID 无效：{value}")),
            }
        } else if let Some(value) = arg.strip_prefix("--test-fixture-focus-id=") {
            any = true;
            if value.is_empty() {
                return Err("期望子控件 ID 为空：--test-fixture-focus-id= 需非空值".to_string());
            }
            focus_id = Some(value.to_string());
        }
    }
    Ok((class, pid, focus_id, any))
}

pub fn parse_test_target_expectation(
    remaining: &[String],
) -> (Option<String>, Option<u32>, Option<String>) {
    let mut class = None;
    let mut pid = None;
    // gate50: the optional third expectation - the UIA AutomationId of the
    // intended sub-control for the synthetic fixture child-focus precheck.
    let mut focus_id = None;
    for arg in remaining {
        if let Some(value) = arg.strip_prefix("--test-target-class=") {
            class = Some(value.to_string());
        } else if let Some(value) = arg.strip_prefix("--test-target-pid=") {
            pid = value.parse::<u32>().ok();
        } else if let Some(value) = arg.strip_prefix("--test-fixture-focus-id=") {
            focus_id = Some(value.to_string());
        }
    }
    (class, pid, focus_id)
}

pub fn split_control_command(
    args: impl IntoIterator<Item = String>,
) -> (Option<ControlCommand>, Vec<String>) {
    let mut command = None;
    let mut remaining = Vec::new();
    for arg in args {
        let taken = match command {
            None if arg == TEST_RECORDING_START_FLAG => {
                command = Some(ControlCommand::Start);
                true
            }
            None if arg == TEST_RECORDING_STOP_FLAG => {
                command = Some(ControlCommand::Stop);
                true
            }
            None if arg == TEST_CORR_FIXTURE_FLAG => {
                command = Some(ControlCommand::CorrFixture);
                true
            }
            None if arg == TEST_CORR_APPLY_FLAG => {
                command = Some(ControlCommand::CorrApplyFixture);
                true
            }
            None if arg == TEST_INSERT_FIXTURE_FLAG => {
                command = Some(ControlCommand::InsertFixture);
                true
            }
            None if arg == TEST_INSERT_DRY_FLAG => {
                command = Some(ControlCommand::InsertDry);
                true
            }
            _ => false,
        };
        if !taken {
            remaining.push(arg);
        }
    }
    (command, remaining)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlResponse {
    Ok,
    Err(String),
}

pub fn format_control_response(response: &ControlResponse) -> String {
    match response {
        ControlResponse::Ok => "ok".to_string(),
        ControlResponse::Err(message) => format!("err {message}"),
    }
}

pub fn parse_control_response(line: &str) -> ControlResponse {
    match line.strip_prefix("err ") {
        Some(message) => ControlResponse::Err(message.to_string()),
        None if line.trim() == "ok" => ControlResponse::Ok,
        None => ControlResponse::Err(format!("unrecognized response: {line}")),
    }
}

/// Resident-instance selection over the pid lock files in the instances
/// directory. Stale locks (dead pids) are filtered before classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstanceSelection {
    Unique(u32),
    None,
    Multiple(Vec<u32>),
}

pub fn select_instance(is_live: impl Fn(u32) -> bool, pids: &[u32]) -> InstanceSelection {
    let live: Vec<u32> = pids.iter().copied().filter(|pid| is_live(*pid)).collect();
    match live.as_slice() {
        [] => InstanceSelection::None,
        [pid] => InstanceSelection::Unique(*pid),
        _ => InstanceSelection::Multiple(live),
    }
}

/// Pid lock files live next to the settings directory.
pub fn instances_dir_from(settings_dir: &Path) -> PathBuf {
    settings_dir.join("instances")
}

/// `*.lock` file stems parsed as pids; unparseable names are ignored.
pub fn parse_lock_pids(stems: impl Iterator<Item = String>) -> Vec<u32> {
    stems
        .filter_map(|stem| {
            stem.strip_suffix(".lock")
                .and_then(|stem| stem.parse::<u32>().ok())
        })
        .collect()
}

/// One-shot client outcome: exit code plus the message to print.
pub fn client_exit_code(command: ControlCommand, response: &ControlResponse) -> (i32, String) {
    match response {
        ControlResponse::Ok => (0, format!("控制命令 {} 已送达运行实例", command.as_text())),
        ControlResponse::Err(message) => {
            (1, format!("控制命令 {} 失败：{message}", command.as_text()))
        }
    }
}

pub fn client_selection_message(selection: &InstanceSelection) -> String {
    match selection {
        InstanceSelection::None => "未找到运行中的 LocalDictation 实例；请先启动主实例".to_string(),
        InstanceSelection::Unique(_) => String::new(),
        InstanceSelection::Multiple(pids) => {
            format!("发现多个运行中的 LocalDictation 实例（pid {pids:?}）；需要恰好一个")
        }
    }
}

/// Writes a `<pid>.lock` file for the lifetime of the guard and removes it on
/// drop so a crashed instance's lock is the only stale residue.
pub struct InstanceLock {
    path: PathBuf,
}

impl InstanceLock {
    pub fn acquire(instances_dir: &Path, pid: u32) -> std::io::Result<Self> {
        std::fs::create_dir_all(instances_dir)?;
        let path = instances_dir.join(format!("{pid}.lock"));
        #[cfg(windows)]
        let start = crate::control_ipc::creation_time(pid).unwrap_or_default();
        #[cfg(not(windows))]
        let start = 0;
        std::fs::write(&path, format!("{pid} {start}\n"))?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_flags_split_with_first_occurrence_winning() {
        let (command, remaining) =
            split_control_command(["--test-recording-start".to_string()].into_iter());
        assert_eq!(command, Some(ControlCommand::Start));
        assert!(remaining.is_empty());

        let (command, remaining) =
            split_control_command(["--test-recording-stop".to_string()].into_iter());
        assert_eq!(command, Some(ControlCommand::Stop));
        assert!(remaining.is_empty());

        let (command, remaining) =
            split_control_command(["--test-corr-fixture".to_string()].into_iter());
        assert_eq!(
            parse_test_target_expectation(&[
                "--test-target-class=LDEditHarnessWindowClass".to_string(),
                "--test-target-pid=332620".to_string(),
                "--unrelated".to_string(),
            ]),
            (
                Some("LDEditHarnessWindowClass".to_string()),
                Some(332620),
                None,
            )
        );
        assert_eq!(
            parse_test_target_expectation(&["--test-target-pid=not-a-pid".to_string()]),
            (None, None, None)
        );
        // gate50: the optional child-focus expectation parses from its flag.
        assert_eq!(
            parse_test_target_expectation(&[
                "--test-target-pid=1".to_string(),
                "--test-fixture-focus-id=ld-textarea-1".to_string(),
            ]),
            (None, Some(1), Some("ld-textarea-1".to_string()))
        );
        assert_eq!(command, Some(ControlCommand::CorrFixture));
        assert!(remaining.is_empty());

        // gate61: the deterministic fixture-apply flag splits the same way.
        let (command, remaining) =
            split_control_command(["--test-corr-apply".to_string()].into_iter());
        assert_eq!(command, Some(ControlCommand::CorrApplyFixture));
        assert!(remaining.is_empty());

        let (command, remaining) = split_control_command(["--other".to_string()].into_iter());
        assert_eq!(command, None);
        assert_eq!(remaining, vec!["--other".to_string()]);

        // Both flags: first wins, the second stays in the remaining args.
        let (command, remaining) = split_control_command(
            [
                "--test-recording-stop".to_string(),
                "--test-recording-start".to_string(),
            ]
            .into_iter(),
        );
        assert_eq!(command, Some(ControlCommand::Stop));
        assert_eq!(remaining, vec!["--test-recording-start".to_string()]);
    }

    #[test]
    fn responses_round_trip_and_junk_is_an_error() {
        assert_eq!(
            parse_control_response(&format_control_response(&ControlResponse::Ok)),
            ControlResponse::Ok
        );
        assert_eq!(
            parse_control_response(&format_control_response(&ControlResponse::Err(
                "管道断开".to_string()
            ))),
            ControlResponse::Err("管道断开".to_string())
        );
        assert!(matches!(
            parse_control_response("garbage"),
            ControlResponse::Err(_)
        ));
    }

    #[test]
    fn instance_selection_filters_stale_locks_before_classifying() {
        let live = |pid: u32| pid == 100 || pid == 200;
        assert_eq!(select_instance(live, &[]), InstanceSelection::None);
        assert_eq!(select_instance(live, &[300]), InstanceSelection::None);
        assert_eq!(
            select_instance(live, &[100, 300]),
            InstanceSelection::Unique(100)
        );
        assert_eq!(
            select_instance(live, &[100, 200, 300]),
            InstanceSelection::Multiple(vec![100, 200])
        );
    }

    #[test]
    fn lock_file_names_parse_to_pids_and_junk_is_ignored() {
        assert_eq!(
            parse_lock_pids(
                [
                    "100.lock".to_string(),
                    "junk.txt".to_string(),
                    "200.lock".to_string()
                ]
                .into_iter()
            ),
            vec![100, 200]
        );
    }

    #[test]
    fn instance_lock_writes_and_removes_its_pid_file() {
        let dir = std::env::temp_dir().join("ld-control-instance-lock-test");
        let _ = std::fs::remove_dir_all(&dir);
        let lock = InstanceLock::acquire(&dir, 4242).expect("lock");
        let path = lock.path().to_path_buf();
        assert_eq!(path, dir.join("4242.lock"));
        assert!(path.is_file());
        drop(lock);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn client_messages_name_the_command_and_the_instance_problem() {
        assert_eq!(
            client_exit_code(ControlCommand::Start, &ControlResponse::Ok),
            (0, "控制命令 start 已送达运行实例".to_string())
        );
        assert_eq!(
            client_exit_code(
                ControlCommand::Stop,
                &ControlResponse::Err("断开".to_string())
            ),
            (1, "控制命令 stop 失败：断开".to_string())
        );
        assert!(client_selection_message(&InstanceSelection::None).contains("未找到"));
        assert!(
            client_selection_message(&InstanceSelection::Multiple(vec![1, 2])).contains("多个")
        );
    }
}
