//! `ld-settings --correction`: the post-final correction bar endpoint.
//!
//! The main process (`ld-windows`) spawns this mode after a finalized text
//! contains a high-confidence near-homophone span: it writes one `init` JSON
//! line to this process's stdin, reads request lines from stdout and writes
//! reply lines back. This app renders the minimal bar (wrong/right fields,
//! candidate buttons, apply / remember / cancel) and keeps the wire semantics
//! in `ld_core::correction_protocol`; the actual document replacement and the
//! lexicon write stay in the main process.

use std::sync::mpsc::{Receiver, Sender};
use std::sync::OnceLock;

use cpui::{App, AppControl, Ui, Waker};
use ld_core::correction_protocol::{
    format_request, parse_correction_reply, CorrectionInit, CorrectionReply,
};

/// The runner waker captured on the first frame so the stdin reader thread
/// can request a redraw when a reply line arrives.
static WAKER: OnceLock<Waker> = OnceLock::new();

/// Wake the UI runner if a frame has been painted at least once.
pub fn wake_ui() {
    if let Some(waker) = WAKER.get() {
        waker.wake();
    }
}

pub struct CorrectionApp {
    pub title: String,
    pub wrong: String,
    pub right: String,
    pub candidates: Vec<String>,
    pub notice: String,
    pub status: String,
    incoming: Receiver<String>,
    outgoing: Sender<String>,
}

impl CorrectionApp {
    /// gate39: candidate selection is its own method so the binding is
    /// testable without the immediate-mode UI.
    pub fn select_candidate(&mut self, candidate: &str) {
        self.right = candidate.to_string();
    }

    pub fn new(
        init: &CorrectionInit,
        incoming: Receiver<String>,
        outgoing: Sender<String>,
    ) -> Self {
        let title = if init.title_prefix.is_empty() {
            "刚才的听写".to_string()
        } else {
            format!("{}的听写", init.title_prefix)
        };
        Self {
            title,
            wrong: init.wrong.clone(),
            right: init.right.clone(),
            candidates: init.candidates.clone(),
            notice: init.notice.clone(),
            status: String::new(),
            incoming,
            outgoing,
        }
    }

    fn send(&self, action: &str, remember: bool) {
        let _ = self
            .outgoing
            .send(format_request(action, &self.wrong, &self.right, remember));
    }
}

impl App for CorrectionApp {
    fn update(&mut self, app: &mut AppControl<'_>) {
        let _ = WAKER.set(app.waker());
        while let Ok(line) = self.incoming.try_recv() {
            match parse_correction_reply(&line) {
                Ok(CorrectionReply::SuggestReply { candidates }) => {
                    self.candidates = candidates;
                }
                Ok(CorrectionReply::ApplyResult { error, close }) => {
                    self.status = error;
                    if close {
                        app.quit();
                        return;
                    }
                }
                Ok(CorrectionReply::Close) => {
                    app.quit();
                    return;
                }
                Ok(CorrectionReply::Unknown) | Err(_) => {}
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.column().p(16).gap(10).children(|ui| {
            ui.heading(format_args!("{}", self.title));
            if !self.notice.is_empty() {
                ui.text(format_args!("{}", self.notice));
            }
            ui.text_input(&mut self.wrong).placeholder("原词");
            ui.text_input(&mut self.right).placeholder("正确词");
            let candidates = self.candidates.clone();
            for candidate in candidates {
                if ui.button(format_args!("{candidate}")).clicked() {
                    self.select_candidate(&candidate);
                }
            }
            ui.text("记住读法和附近的搭配，供以后推荐候选。");
            if ui.button("应用并记住").clicked() {
                self.send("apply", true);
            }
            if ui.button("仅应用").clicked() {
                self.send("apply", false);
            }
            if ui.button("仅记住").clicked() {
                self.send("remember_only", false);
            }
            if ui.button("取消").clicked() {
                let _ = self.outgoing.send(format_request("cancel", "", "", false));
            }
            if !self.status.is_empty() {
                ui.text(format_args!("{}", self.status));
            }
        });
    }
}

/// Run the correction bar until the main process closes it or the user quits.
pub fn run_correction(
    init: CorrectionInit,
    incoming: Receiver<String>,
    outgoing: Sender<String>,
) -> Result<(), cpui::Error> {
    cpui::run(
        correction_options(),
        CorrectionApp::new(&init, incoming, outgoing),
    )
}

fn correction_options() -> cpui::Options {
    // Opening a suggestion must leave the current typing target active.
    // Only clicking into the editor explicitly takes keyboard focus.
    cpui::Options::new("纠正上一句")
        .focused(false)
        .always_on_top(true)
}

#[test]
fn opening_a_correction_does_not_request_keyboard_focus() {
    assert!(!correction_options().focused);
}

#[cfg(test)]
mod tests {
    /// gate39: the candidate-click binding is product logic independent of
    /// the input path; UIA Invoke on cpui's owner-drawn buttons is a CUA
    /// capability question, but the binding itself must select the candidate.
    #[test]
    fn candidate_click_selects_the_candidate_as_right() {
        let init = CorrectionInit {
            wrong: "礼八二".to_string(),
            right: String::new(),
            candidates: vec!["礼拜二".to_string()],
            personal_terms: Vec::new(),
            notice: String::new(),
            replace_mode: "native".to_string(),
            title_prefix: "刚才".to_string(),
            hide_expand: true,
            auto_dismiss_ms: 4500,
            rect: None,
            has_rect: false,
        };
        let (_incoming_tx, incoming) = mpsc::channel();
        let (outgoing_tx, _outgoing) = mpsc::channel();
        let mut app = CorrectionApp::new(&init, incoming, outgoing_tx);
        app.select_candidate("礼拜二");
        assert_eq!(app.right, "礼拜二");
    }

    use std::sync::mpsc;

    use super::*;
    use ld_core::correction_protocol::CorrectionInit;

    /// Headless smoke: the bar declares two frames and processes one reply
    /// line (which closes it) without panicking.
    #[test]
    fn correction_app_renders_two_frames_offscreen() {
        let init = CorrectionInit {
            wrong: "礼八二".to_string(),
            right: String::new(),
            candidates: vec!["礼拜二".to_string()],
            personal_terms: Vec::new(),
            notice: String::new(),
            replace_mode: "native".to_string(),
            title_prefix: "刚才".to_string(),
            hide_expand: true,
            auto_dismiss_ms: 4500,
            rect: None,
            has_rect: false,
        };
        let (incoming_tx, incoming) = mpsc::channel();
        let (outgoing_tx, _outgoing_rx) = mpsc::channel();
        incoming_tx
            .send(r#"{"action":"apply_result","error":"","close":true}"#.to_string())
            .unwrap();
        cpui::doctest::run(CorrectionApp::new(&init, incoming, outgoing_tx));
    }
}
