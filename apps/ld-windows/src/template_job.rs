//! A template uses a single background apartment from the key-up snapshot
//! through the final readback. UIA elements must never cross apartments.
use crate::{app::current_output_focus, input::EditTarget, win32};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, SyncSender, TryRecvError},
    Arc,
};
use std::time::{Duration, Instant};

const WRITE_WINDOW: Duration = Duration::from_secs(3);

#[derive(Default)]
pub struct TemplateLane(Arc<AtomicBool>);
struct Busy(Arc<AtomicBool>);
impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
pub struct TemplateJob {
    body: SyncSender<(String, Instant)>,
    result: Receiver<Result<(), String>>,
    cancelled: Arc<AtomicBool>,
    submitted: Option<Instant>,
}
impl Drop for TemplateJob {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

impl TemplateLane {
    pub fn arm(&self, id: u64) -> Result<TemplateJob, String> {
        let focus = current_output_focus().ok_or("没有可写入的输入框")?;
        let pid = win32::window_process_id(focus.0.active).ok_or("无法核对目标进程")?;
        let valid = move || {
            if current_output_focus() != Some(focus)
                || win32::window_process_id(focus.0.active) != Some(pid)
                || !win32::input_desktop_available()
            {
                return Err("模板目标已变化，已停止输入".to_string());
            }
            Ok(())
        };
        self.start(move || {
            valid()?;
            let mut target = EditTarget::open(id)?;
            valid()?;
            Ok(
                move |body: String, guard: &dyn Fn() -> Result<(), String>| {
                    target.insert_template(id, &body, &|| {
                        valid()?;
                        guard()
                    })
                },
            )
        })
    }

    // The arm closure builds and consumes the target on this same thread.
    // Only text, expiry and the operation result go over the channels.
    fn start<F, W>(&self, arm: F) -> Result<TemplateJob, String>
    where
        F: FnOnce() -> Result<W, String> + Send + 'static,
        W: FnOnce(String, &dyn Fn() -> Result<(), String>) -> Result<(), String> + 'static,
    {
        if self.0.swap(true, Ordering::AcqRel) {
            return Err("上一项输入验证尚未退出".into());
        }
        let busy = Busy(self.0.clone());
        let (body, rx) = mpsc::sync_channel::<(String, Instant)>(1);
        let (tx, result) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        std::thread::Builder::new()
            .name("template-uia".into())
            .spawn(move || {
                let outcome = (|| {
                    let insert = arm()?;
                    let (text, deadline) = rx
                        .recv_timeout(Duration::from_secs(12))
                        .map_err(|_| "模板请求已取消".to_string())?;
                    let guard = || {
                        if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
                            Err("模板请求已取消或超时".to_string())
                        } else {
                            Ok(())
                        }
                    };
                    guard()?;
                    insert(text, &guard)
                })();
                drop(busy);
                let _ = tx.send(outcome);
            })
            .map_err(|e| format!("无法启动输入验证线程：{e}"))?;
        Ok(TemplateJob {
            body,
            result,
            cancelled,
            submitted: None,
        })
    }
}
impl TemplateJob {
    pub fn submit(&mut self, body: &str) {
        let deadline = Instant::now() + WRITE_WINDOW;
        self.submitted = Some(deadline);
        // If the worker has already failed its initial observation, poll()
        // will return the specific error, not a generic send failure.
        let _ = self.body.try_send((body.to_string(), deadline));
    }
    pub fn poll(&mut self) -> Option<Result<(), String>> {
        let deadline = self.submitted?;
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Disconnected) => Some(Err("模板输入验证线程已退出".into())),
            Err(TryRecvError::Empty) if Instant::now() >= deadline => {
                self.cancelled.store(true, Ordering::Release);
                Some(Err("模板输入验证超时，请核对目标内容".into()))
            }
            Err(TryRecvError::Empty) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stalled_template_provider_does_not_block_the_ui_or_write_after_cancel() {
        for timeout in [false, true] {
            let lane = TemplateLane::default();
            let (entered, started) = mpsc::channel();
            let (release, resume) = mpsc::channel();
            let (wrote, writes) = mpsc::channel();
            let main = std::thread::current().id();
            let mut job = lane
                .start(move || {
                    assert_ne!(main, std::thread::current().id());
                    Ok(
                        move |text: String, valid: &dyn Fn() -> Result<(), String>| {
                            entered.send(()).unwrap();
                            resume.recv_timeout(Duration::from_secs(3)).unwrap();
                            valid()?;
                            wrote.send(text).unwrap();
                            Ok(())
                        },
                    )
                })
                .unwrap();
            job.submit("fixture");
            started.recv_timeout(Duration::from_secs(3)).unwrap();
            assert!(job.poll().is_none());
            assert!(lane
                .start(|| Ok(|_: String, _: &dyn Fn() -> Result<(), String>| Ok(())))
                .is_err());
            if timeout {
                job.submitted = Some(Instant::now());
                assert!(job.poll().unwrap().is_err());
            }
            drop(job);
            release.send(()).unwrap();
            assert!(matches!(
                writes.recv_timeout(Duration::from_secs(3)),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ));
        }
    }

    #[test]
    fn template_snapshot_and_insertion_share_a_thread_and_report_errors() {
        let lane = TemplateLane::default();
        let mut job = lane
            .start(|| {
                let tid = std::thread::current().id();
                Ok(
                    move |body: String, valid: &dyn Fn() -> Result<(), String>| {
                        valid()?;
                        assert_eq!(tid, std::thread::current().id());
                        assert_eq!(body, "example");
                        Err("focus changed".to_string())
                    },
                )
            })
            .unwrap();
        job.submit("example");
        assert_eq!(
            job.result
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap_err(),
            "focus changed"
        );
    }
}
