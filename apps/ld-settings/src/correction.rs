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
use std::time::{Duration, Instant};
mod placement;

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
    personal: Vec<String>,
    anchor: Option<[i32; 4]>,
    retries: u8,
    timeout: Option<Duration>,
    counting_since: Option<Instant>,
    incoming: Receiver<String>,
    outgoing: Sender<String>,
}

impl CorrectionApp {
    /// gate39: candidate selection is its own method so the binding is
    /// testable without the immediate-mode UI.
    pub fn select_candidate(&mut self, candidate: &str) {
        if self.is_alternative(candidate) {
            self.timeout = None;
            self.right = candidate.to_string();
        }
    }

    fn is_alternative(&self, word: &str) -> bool {
        let trimmed = word.trim();
        !trimmed.is_empty() && trimmed != self.wrong.trim()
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
            personal: init.personal_terms.clone(),
            anchor: init.rect.filter(|_| init.has_rect),
            retries: 3,
            timeout: (init.auto_dismiss_ms > 0)
                .then(|| Duration::from_millis(init.auto_dismiss_ms.min(600_000) as u64)),
            counting_since: None,
            incoming,
            outgoing,
        }
    }

    // Count only time outside the bar. Editing or selecting a suggestion
    // disables automatic dismissal for the rest of this correction.
    fn remaining(&mut self, now: Instant, interacted: bool, hovering: bool) -> Option<Duration> {
        if interacted {
            self.timeout = None;
        }
        let left = self.timeout.as_mut()?;
        if let Some(start) = self.counting_since.take() {
            *left = left.saturating_sub(now.saturating_duration_since(start));
        }
        if !hovering {
            self.counting_since = Some(now);
        }
        Some(*left)
    }

    fn send(&self, action: &str, remember: bool) {
        let _ = self
            .outgoing
            .send(format_request(action, &self.wrong, &self.right, remember));
    }
}

impl App for CorrectionApp {
    fn update(&mut self, app: &mut AppControl<'_>) {
        // Overriding App::update also overrides cpui's default last-window
        // shutdown. The title-bar X must release both processes' IPC handles.
        if app.windows().is_empty() {
            app.quit();
            return;
        }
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
        if let Some(anchor) = self.anchor {
            if placement::move_bar(anchor) || self.retries == 0 {
                self.anchor = None;
            } else {
                self.retries -= 1;
                ui.request_repaint_after(Duration::from_millis(50));
            }
        }
        let input = ui.input();
        let hovering = input.pointer.is_some() && !input.touch;
        let active = input.pressed
            || input.down
            || !input.keys.is_empty()
            || !input.text.is_empty()
            || !input.preedit.is_empty();
        if ui.key_pressed(cpui::Key::Escape) {
            ui.quit();
            return;
        }
        if let Some(left) = self.remaining(Instant::now(), active, hovering) {
            // Closing an untouched offer is deliberately silent. The explicit
            // Cancel button has different learning semantics in the resident.
            if !hovering && left.is_zero() {
                ui.quit();
                return;
            }
            // cpui can coalesce movement over empty space and skip a
            // redraw on leave. Sample only while auto-dismiss is armed.
            let poll = Duration::from_millis(200);
            ui.request_repaint_after(if hovering { poll } else { left.min(poll) });
        }
        ui.scroll().fill().children(|ui| {
            ui.column().w_fill().p(12).gap(8).children(|ui| {
                ui.heading(&self.title).text_size(16);
                if !self.notice.is_empty() {
                    ui.text(&self.notice).text_sm();
                }
                ui.row().w_fill().items_center().gap(6).children(|ui| {
                    let original = ui
                        .text_input(&mut self.wrong)
                        .w_fill()
                        .placeholder("原词")
                        .response();
                    ui.text("→");
                    let revised = ui
                        .text_input(&mut self.right)
                        .w_fill()
                        .placeholder("正确词")
                        .response();
                    if original.focused()
                        || revised.focused()
                        || original.changed()
                        || revised.changed()
                    {
                        self.timeout = None;
                    }
                });
                let mut chosen = None;
                ui.row().w_fill().gap(6).flex_wrap().children(|ui| {
                    // The original can be edited and the resident may send
                    // replacement lists. Compare against the current text.
                    for word in self.candidates.iter().filter(|w| self.is_alternative(w)) {
                        let button = ui.button(word);
                        let button = if self.personal.contains(word) {
                            button.icon(cpui::IconName::Star)
                        } else {
                            button
                        };
                        if button.clicked() {
                            chosen = Some(word.clone());
                        }
                    }
                });
                if let Some(word) = chosen {
                    self.select_candidate(&word);
                }
                if !self.status.is_empty() {
                    ui.text(&self.status).text_sm();
                }
                let invalid = self.wrong.trim().is_empty() || !self.is_alternative(&self.right);
                ui.row().w_fill().gap(6).flex_wrap().children(|ui| {
                    let apply = ui.button("应用并记住");
                    let apply = if invalid {
                        apply.outline()
                    } else {
                        apply.primary()
                    };
                    if apply.disabled(invalid).clicked() {
                        self.send("apply", true);
                    }
                    if ui.button("仅应用").disabled(invalid).clicked() {
                        self.send("apply", false);
                    }
                    if ui.button("仅记住").disabled(invalid).clicked() {
                        self.send("remember_only", false);
                    }
                    if ui.button("取消").ghost().clicked() {
                        self.send("cancel", false);
                    }
                });
                ui.text(if invalid {
                    "选择候选或输入与原词不同的正确词。"
                } else {
                    "记住读法和附近的搭配，供以后推荐候选。"
                })
                .text_sm()
                .muted();
            });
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
    let theme = |mut theme: cpui::Theme| {
        theme.disabled_opacity = 0.72;
        theme.with_accent(cpui::Color::hex(0x116b62))
    };
    cpui::Options::new("纠正上一句")
        .themes(theme(cpui::Theme::light()), theme(cpui::Theme::dark()))
        .size(500, 255)
        .min_size(370, 190)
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
        let now = Instant::now();
        assert_eq!(
            app.remaining(now, false, false),
            Some(Duration::from_millis(4500))
        );
        assert_eq!(
            app.remaining(now + Duration::from_secs(5), false, false),
            Some(Duration::ZERO)
        );
        assert!(_outgoing.try_recv().is_err());
        app.select_candidate("礼拜二");
        assert!(app
            .remaining(now + Duration::from_secs(8), false, false)
            .is_none());
        let (_tx, rx) = mpsc::channel();
        let (tx, _rx) = mpsc::channel();
        let mut typing = CorrectionApp::new(&init, rx, tx);
        assert!(typing.remaining(now, true, false).is_none());
        assert!(typing
            .remaining(now + Duration::from_secs(5), false, false)
            .is_none());
        assert_eq!(app.right, "礼拜二");
    }

    use std::sync::mpsc;

    use super::*;
    use ld_core::correction_protocol::CorrectionInit;

    fn sample_offer() -> CorrectionInit {
        CorrectionInit {
            wrong: "瑞迪斯".into(),
            right: String::new(),
            candidates: vec!["Redis".into(), "瑞迪斯".into()],
            personal_terms: vec![],
            notice: String::new(),
            replace_mode: "native".into(),
            title_prefix: String::new(),
            hide_expand: true,
            auto_dismiss_ms: 4500,
            rect: None,
            has_rect: false,
        }
    }

    #[test]
    fn hover_pauses_and_leave_resumes_only_the_unused_time() {
        let init = sample_offer();
        let (_tx, rx) = mpsc::channel();
        let (send, output) = mpsc::channel();
        let mut app = CorrectionApp::new(&init, rx, send);
        let start = Instant::now();
        let ms = Duration::from_millis;
        for (tick, hover, left) in [
            (0, false, 4500),
            (1500, true, 3000),
            (7000, true, 3000),
            (8000, false, 3000),
            (8500, true, 2500),
            (12000, false, 2500),
            (14499, false, 1),
            (14500, false, 0),
        ] {
            assert_eq!(
                app.remaining(start + ms(tick), false, hover),
                Some(ms(left))
            );
        }
        assert!(output.try_recv().is_err());
        app.select_candidate(" 瑞迪斯 ");
        assert!(app.right.is_empty() && app.timeout.is_some());
        app.wrong = "Redis".into();
        assert!(!app.is_alternative("Redis"));
        assert!(app.is_alternative("瑞迪斯"));
        assert!(!app.is_alternative(" "));
    }

    #[test]
    fn pointer_in_the_rendered_bar_holds_it_until_leave_without_a_click() {
        let mut offer = sample_offer();
        offer.auto_dismiss_ms = 100;
        let (_tx, rx) = mpsc::channel();
        let (send, output) = mpsc::channel();
        let mut app = CorrectionApp::new(&offer, rx, send);
        let mut screen = cpui::Offscreen::new(500., 255., 1.).unwrap();
        let mut ctx = cpui::Context::new(cpui::Theme::light());
        ctx.input.pointer = Some((54., 98.));
        ctx.frame(&mut screen, &mut app);
        std::thread::sleep(Duration::from_millis(150));
        ctx.frame(&mut screen, &mut app);
        assert!(app.counting_since.is_none());
        assert_eq!(app.timeout, Some(Duration::from_millis(100)));
        assert!(ctx
            .accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Redis")));
        assert!(!ctx
            .accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some("瑞迪斯")));
        ctx.input.pointer = None;
        ctx.frame(&mut screen, &mut app);
        assert!(app.counting_since.is_some());
        std::thread::sleep(Duration::from_millis(150));
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.timeout, Some(Duration::ZERO));
        assert!(output.try_recv().is_err());
    }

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
