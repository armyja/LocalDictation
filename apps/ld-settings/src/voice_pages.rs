use std::path::Path;
use std::time::{Duration, Instant};

use cpui::Ui;
use ld_core::hotkey_binding::DictationBinding;
use ld_core::voice_settings::{
    read_voice_settings, save_dictation_mode, save_indicator_opacity, save_number_style,
    save_silence_duration, save_snippet_hotkey, save_voice_template, update_server, DictationMode,
    NumberStyle, VoiceSettings,
};
use ld_core::{save_boolean_setting, StoreError};

use crate::{Page, SettingsApp};

fn silence_milliseconds(input: &str) -> Option<u32> {
    let seconds = input.trim().parse::<f64>().ok()?;
    (0.8..=10.0)
        .contains(&seconds)
        .then(|| (seconds * 1000.0).round() as u32)
}

#[cfg(test)]
#[test]
fn silence_duration_accepts_seconds_and_rejects_invalid_values() {
    assert_eq!(silence_milliseconds("3"), Some(3000));
    assert_eq!(silence_milliseconds(" 2.5 "), Some(2500));
    assert_eq!(silence_milliseconds("0.8"), Some(800));
    assert_eq!(silence_milliseconds("10"), Some(10000));
    for invalid in ["0.7", "10.1", "NaN", "", "3000"] {
        assert_eq!(silence_milliseconds(invalid), None);
    }
}

fn server_port(input: &str) -> Option<u16> {
    let port = input.trim().parse::<u16>().ok()?;
    (port != 0).then_some(port)
}

#[cfg(test)]
#[test]
fn server_port_accepts_valid_ports_and_rejects_invalid() {
    assert_eq!(server_port("8766"), Some(8766));
    assert_eq!(server_port(" 8877 "), Some(8877));
    assert_eq!(server_port("0"), None);
    assert_eq!(server_port("65536"), None);
    assert_eq!(server_port("8766.0"), None);
    assert_eq!(server_port(""), None);
    assert_eq!(server_port("abc"), None);
}

pub(super) fn binding_label(binding: DictationBinding) -> String {
    match binding {
        DictationBinding::Mouse4 => "鼠标侧键 4（MOUSE4）".into(),
        DictationBinding::Mouse5 => "鼠标侧键 5（MOUSE5）".into(),
        DictationBinding::RightCtrl => "右 Ctrl".into(),
        DictationBinding::FunctionKey(_) => binding.canonical(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BindingTarget {
    Dictation,
    Template,
}

impl BindingTarget {
    fn page(self) -> Page {
        match self {
            Self::Dictation => Page::DictationKeys,
            Self::Template => Page::VoiceTemplates,
        }
    }
}

#[derive(Default)]
struct TemplateDraft {
    previous: Option<String>,
    trigger: String,
    body: String,
}

pub(super) struct VoicePages {
    pub(super) settings: VoiceSettings,
    status: String,
    saved_until: Option<Instant>,
    snippet_binding_input: String,
    server_port_input: String,
    idle_input: String,
    silence_seconds: String,
    opacity_percent: u32,
    template: Option<TemplateDraft>,
    detection: Option<(BindingTarget, detect::Capture)>,
}

impl VoicePages {
    pub(super) fn load(path: &Path) -> Self {
        let (settings, status) = match read_voice_settings(path) {
            Ok(settings) => (settings, String::new()),
            Err(error) => (VoiceSettings::default(), format!("读取设置失败：{error}")),
        };
        Self {
            snippet_binding_input: settings
                .snippet_hotkey
                .map(|binding| binding.canonical())
                .unwrap_or_default(),
            silence_seconds: (f64::from(settings.toggle_silence_ms) / 1000.0).to_string(),
            opacity_percent: (settings.recording_indicator_opacity * 100.0).round() as u32,
            server_port_input: settings.server_port.to_string(),
            idle_input: settings.server_idle_seconds.to_string(),
            settings,
            status,
            saved_until: None,
            template: None,
            detection: None,
        }
    }
}

impl SettingsApp {
    pub(super) fn voice_page_changed(&mut self) {
        self.voice.status.clear();
        self.voice.saved_until = None;
    }

    pub(super) fn render_voice_feedback(&mut self, ui: &mut Ui<'_>) {
        if let Some(deadline) = self.voice.saved_until {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.voice_page_changed();
            } else {
                ui.request_repaint_after(remaining);
            }
        }
        if !self.voice.status.is_empty() {
            ui.text(&self.voice.status).text_sm();
        }
    }

    pub(super) fn voice_error(&self) -> &str {
        &self.voice.status
    }

    // Sync fields which still match their old value. Preserve unsaved drafts.
    pub(super) fn reload_voice(&mut self) -> bool {
        let Some(path) = self.settings_path.as_deref() else {
            return false;
        };
        let settings = match read_voice_settings(path) {
            Ok(v) => v,
            Err(error) => {
                self.voice.status = format!("读取设置失败：{error}");
                self.voice.saved_until = None;
                return false;
            }
        };
        fn sync<T: PartialEq>(input: &mut T, old: T, new: T) {
            if *input == old {
                *input = new;
            }
        }
        let old = &self.voice.settings;
        let ms = |t: u32| (f64::from(t) / 1000.0).to_string();
        let opacity = |x: f64| (x * 100.0).round() as u32;
        let snippet = |s: Option<DictationBinding>| s.map(|v| v.canonical()).unwrap_or_default();
        sync(
            &mut self.voice.server_port_input,
            old.server_port.to_string(),
            settings.server_port.to_string(),
        );
        sync(
            &mut self.voice.idle_input,
            old.server_idle_seconds.to_string(),
            settings.server_idle_seconds.to_string(),
        );
        sync(
            &mut self.voice.silence_seconds,
            ms(old.toggle_silence_ms),
            ms(settings.toggle_silence_ms),
        );
        sync(
            &mut self.voice.opacity_percent,
            opacity(old.recording_indicator_opacity),
            opacity(settings.recording_indicator_opacity),
        );
        sync(
            &mut self.voice.snippet_binding_input,
            snippet(old.snippet_hotkey),
            snippet(settings.snippet_hotkey),
        );
        sync(
            &mut self.general.binding_input,
            old.hotkey.canonical(),
            settings.hotkey.canonical(),
        );
        self.general.current = settings.hotkey.canonical();
        self.voice.settings = settings;
        true
    }

    fn save_idle(&mut self) {
        let Ok(seconds) = self.voice.idle_input.trim().parse::<u64>() else {
            self.voice.saved_until = None;
            self.voice.status = "空闲卸载时间应为 1 到 86400 秒的整数。".into();
            return;
        };
        if self.save_voice_option("空闲卸载时间已保存。", |path| {
            ld_core::voice_settings::save_server_idle_seconds(path, seconds)
        }) {
            self.voice.idle_input = self.voice.settings.server_idle_seconds.to_string();
        }
    }

    fn save_voice_option(
        &mut self,
        success: &str,
        save: impl FnOnce(&Path) -> Result<(), StoreError>,
    ) -> bool {
        let result = match self.settings_path.as_deref() {
            Some(path) => save(path),
            None => {
                self.voice.status = "没有设置文件路径。".into();
                return false;
            }
        };
        self.voice.saved_until = None;
        match result {
            Ok(()) => {
                self.voice.status = success.into();
                self.voice.saved_until = Some(Instant::now() + Duration::from_secs(3));
                self.reload_voice()
            }
            Err(error) => {
                self.voice.status = format!("保存失败：{error}");
                false
            }
        }
    }

    pub(super) fn poll_binding_detection(&mut self, ui: &mut Ui<'_>) {
        let Some((target, capture)) = self.voice.detection.as_mut() else {
            return;
        };
        if self.page != target.page() || ui.key_pressed(cpui::Key::Escape) {
            self.voice.detection = None;
            self.voice.status.clear();
            return;
        }
        match capture.poll() {
            Ok(Some(binding)) => {
                let field = match target {
                    BindingTarget::Dictation => &mut self.general.binding_input,
                    BindingTarget::Template => &mut self.voice.snippet_binding_input,
                };
                *field = binding.canonical();
                self.voice.detection = None;
                self.voice.status = "已识别按键，可以保存。".into();
            }
            Ok(None) => ui.request_repaint_after(Duration::from_millis(10)),
            Err(error) => {
                self.voice.detection = None;
                self.voice.status = error.into();
            }
        }
    }

    fn binding_detect_button(&mut self, ui: &mut Ui<'_>, target: BindingTarget) {
        if self.voice.detection.is_some() {
            if ui.button("取消按键识别").clicked() {
                self.voice.detection = None;
                self.voice.status.clear();
            }
        } else if ui.button("按键识别").clicked() {
            self.voice.saved_until = None;
            match detect::Capture::start() {
                Ok(capture) => {
                    self.voice.detection = Some((target, capture));
                    self.voice.status = "请按下并松开鼠标侧键、F1–F12 或右 Ctrl。".into();
                    ui.request_repaint();
                }
                Err(error) => self.voice.status = error.into(),
            }
        }
    }

    pub(super) fn dictation_keys_page(&mut self, ui: &mut Ui<'_>) {
        ui.scroll().fill().children(|ui| {
            ui.column().w_fill().p(16).gap(12).children(|ui| {
                ui.heading("听写键");
                ui.text("选项即时保存。改动按键、时长或滑块后，请点对应的保存按钮。").text_sm().muted();
                ui.card().children(|ui| {
                    ui.column().gap(8).children(|ui| {
                        ui.heading("快捷键").text_size(17);
                        ui.text(format_args!(
                            "已绑定：{}",
                            binding_label(self.voice.settings.hotkey)
                        ));
                        ui.text_input(&mut self.general.binding_input)
                            .w_fill()
                            .placeholder("例如 MOUSE5、F9 或 right ctrl");
                        ui.row().flex_wrap().gap(8).children(|ui| {
                            self.binding_detect_button(ui, BindingTarget::Dictation);
                            if ui
                                .button("保存听写键")
                                .primary()
                                .disabled(self.voice.detection.is_some())
                                .clicked()
                            {
                                let saved=self.save_hotkey();
                                self.voice.status=self.general.status.clone();
                                self.voice.saved_until=saved
                                    .then(|| Instant::now() + Duration::from_secs(3));
                            }
                        });
                        ui.text("支持鼠标侧键、F1–F12 和右 Ctrl。").text_sm();
                        if self.voice.detection.is_some() {
                            ui.text("请按下并松开要绑定的按键。").text_sm();
                        }
                    });
                });

                ui.card().children(|ui| {
                    ui.column().gap(8).children(|ui| {
                        ui.heading("录音方式").text_size(17);
                        let mut mode = self.voice.settings.mode;
                        ui.radio(&mut mode, DictationMode::Hold, "按住说话，松开定稿");
                        ui.radio(&mut mode, DictationMode::Toggle, "按一次开始，再按一次定稿");
                        if mode != self.voice.settings.mode {
                            self.save_voice_option("录音方式已保存。", |path| {
                                save_dictation_mode(path, mode)
                            });
                        }
                        let mut long = self.voice.settings.long_dictation;
                        ui.checkbox(&mut long, "长篇听写（按自然停顿分段，手动结束）");
                        if long != self.voice.settings.long_dictation {
                            self.save_voice_option("长篇听写选项已保存。", |path| {
                                save_boolean_setting(path, "long_dictation", long)
                            });
                        }
                        let toggle = self.voice.settings.mode == DictationMode::Toggle && !long;
                        let mut auto_stop = self.voice.settings.toggle_silence_auto_stop;
                        ui.checkbox(&mut auto_stop, "静音后自动结束")
                            .disabled(!toggle);
                        if long {
                            ui.text("短暂停顿继续听写。使用本地 Silero，缺模型时保留普通分段。").text_sm();
                        } else if !toggle {
                            ui.text("选择「按一次开始，再按一次定稿」后，才能设置自动结束。")
                                .text_sm();
                        } else {
                            ui.text("从开始录音计时，检测到说话会重新计算静音。")
                                .text_sm();
                        }
                        if toggle && auto_stop {
                            let mut speech = self.voice.settings.speech_stop;
                            ui.checkbox(&mut speech, "使用 CPU 人声检测（Silero）");
                            if speech != self.voice.settings.speech_stop {
                                self.save_voice_option("人声检测选项已保存。", |path| {
                                    save_boolean_setting(path, "speech_stop", speech)
                                });
                            }
                            if speech {
                                ui.text("时长太短可能截断下一句。未开口时前 3 秒不会自动结束。模型不可用时按音量判断。").text_sm();
                            }
                        }
                                if auto_stop != self.voice.settings.toggle_silence_auto_stop {
                                    self.save_voice_option("静音设置已保存。", |path|
                                        save_boolean_setting(path,"toggle_silence_auto_stop",auto_stop));
                                }
                        if toggle && auto_stop { ui.text("静音时长（秒）");
                        ui.row()
                            .w_fill()
                            .flex_wrap()
                            .gap(8)
                            .items_center()
                            .children(|ui| {
                                ui.text_input(&mut self.voice.silence_seconds)
                                    .w(180)
                                    .placeholder("0.8–10 秒，例如 3")
                                    .disabled(!toggle);
                                let save=ui.button("保存时长").disabled(!toggle).clicked();
                                let recommend=toggle && auto_stop && self.voice.settings.speech_stop
                                    && ui.button("用推荐的 3 秒").clicked();
                                if recommend || save {
                                    let ms=if recommend {Some(3000)} else {silence_milliseconds(&self.voice.silence_seconds)};
                                    if let Some(ms)=ms {
                                        if self.save_voice_option("静音时长已保存。",|path| save_silence_duration(path,ms)){
                                            self.voice.silence_seconds=(f64::from(self.voice.settings.toggle_silence_ms)/1000.).to_string();
                                        }
                                    } else {
                                        self.voice.saved_until=None;
                                        self.voice.status="请输入 0.8 到 10 秒之间的时长。".into();
                                    }
                                }
                            });
                        }
                        if toggle && auto_stop {
                            ui.text("可直接输入秒数，例如 3 或 2.5，再点保存时长。")
                                .text_sm();
                        }
                    });
                });

                ui.card().children(|ui| {
                    ui.column().gap(8).children(|ui| {
                        ui.heading("录音提示").text_size(17);
                        let mut enabled = self.voice.settings.recording_indicator;
                        ui.checkbox(&mut enabled, "录音时在鼠标旁显示动态图标");
                        if enabled != self.voice.settings.recording_indicator {
                            self.save_voice_option("录音图标设置已保存。", |path| {
                                save_boolean_setting(path, "recording_indicator", enabled)
                            });
                        }
                        ui.text(format_args!(
                            "图标不透明度 · {}%",
                            self.voice.opacity_percent
                        ));
                        ui.slider(&mut self.voice.opacity_percent, 30..=100).step(5);
                        if ui.button("保存不透明度").clicked() {
                            let opacity = f64::from(self.voice.opacity_percent) / 100.0;
                            self.save_voice_option("图标不透明度已保存。", |path| {
                                save_indicator_opacity(path, opacity)
                            });
                        }
                    });
                });

                ui.card().children(|ui| {
                    ui.column().gap(8).children(|ui| {
                        ui.heading("文字格式").text_size(17);
                        let mut style = self.voice.settings.number_style;
                        ui.row().w_fill().flex_wrap().items_center().gap(12).children(|ui| {
                            ui.text("数字格式");
                            ui.radio(&mut style, NumberStyle::Off, "不转换");
                            ui.radio(&mut style, NumberStyle::Arabic, "数字和百分比");
                            ui.radio(&mut style, NumberStyle::Math, "数字、百分比和算式");
                        });
                        if style != self.voice.settings.number_style {
                            self.save_voice_option("数字格式已保存，下一句生效。", |path| {
                                save_number_style(path, style)
                            });
                        }
                        ui.text(match self.voice.settings.number_style {
                            NumberStyle::Off => "保留原来的读法，如「百分之七点五」「一百加二十」。",
                            NumberStyle::Arabic => "百分之七点五 → 7.5%　　一百加二十 → 100加20",
                            NumberStyle::Math => "百分之七点五 → 7.5%　　一百加二十 → 100+20",
                        }).text_sm();
                        let mut join = self.voice.settings.join_spaced_uppercase;
                        ui.checkbox(&mut join, "合并分隔的大写字母（X Y Z → XYZ）");
                        if join != self.voice.settings.join_spaced_uppercase {
                            self.save_voice_option("文字格式已保存。", |path| {
                                save_boolean_setting(path, "join_spaced_uppercase", join)
                            });
                        }
                    });
                });

            });
        });
    }

    pub(super) fn server_page(&mut self, ui: &mut Ui<'_>) {
        ui.scroll().fill().children(|ui| {
            ui.column().w_fill().p(20).gap(12).children(|ui|{
                ui.heading("本机服务");
                ui.text(self.runtime_label(true));
                ui.text("供其他应用调用离线语音识别。日常桌面听写无需开启。");
                ui.card().children(|ui| {
                    ui.column().gap(8).children(|ui| {
                        ui.heading("服务器模式").text_size(17);
                        let mut enabled = self.voice.settings.server_enabled;
                        ui.checkbox(&mut enabled, "启用服务器（默认关闭）");
                        if enabled != self.voice.settings.server_enabled {
                            self.save_voice_option("服务器设置已保存，空闲时生效。", |path| {
                                update_server(path, Some(enabled), None)
                            });
                        }
                        ui.text("服务器端口");
                        ui.row()
                            .w_fill()
                            .flex_wrap()
                            .gap(8)
                            .items_center()
                            .children(|ui| {
                                ui.text_input(&mut self.voice.server_port_input)
                                    .w(180)
                                    .placeholder("例如 8766");
                                if ui.button("保存端口").clicked() {
                                    match server_port(&self.voice.server_port_input) {
                                        Some(port) => {
                                            if self.save_voice_option("服务器端口已保存，空闲时生效。", |path| update_server(path,None,Some(port))) {
                                        self.voice.server_port_input=self.voice.settings.server_port.to_string();
                                    }
                                        }
                                        None => {
                                            self.voice.saved_until = None;
                                            self.voice.status =
                                                "端口必须是 1 到 65535 之间的整数。".into();
                                        }
                                    }
                                }
                            });
                        ui.text("首个语音连接会加载模型，可能需等待几秒。断开全部语音连接后，空闲达到以下秒数就释放模型。").text_sm();
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text_input(&mut self.voice.idle_input).w(110).placeholder("默认 300");
                            if ui.button("保存空闲秒数").clicked() {
                                self.save_idle();
                            }
                        });
                    });
                });
                let port=self.active_port();
                ui.heading(if port.is_some() {"当前连接地址"} else {"配置地址 · 未确认监听"}).text_size(17);
                let endpoint=port.unwrap_or(self.voice.settings.server_port);
                ui.text(format_args!("ws://127.0.0.1:{endpoint}/v1/realtime")).mono();
                if port.is_some() && (!self.voice.settings.server_enabled || endpoint!=self.voice.settings.server_port) {
                    ui.text("当前监听与保存的配置不同。请以运行状态为准，切换可能需要等待听写结束。").text_sm();
                }
                ui.text("仅监听本机，跨机请使用 SSH 隧道。服务跳过桌面词库、改口整理与 LLM 润色。").muted();
                ui.text("端口被占用时会重试。协议与跨机示例见 docs/rust-asr-tunnel.md。").text_sm().muted();
            });
        });
    }

    fn save_template_binding(&mut self, clear: bool) {
        let binding = if clear {
            None
        } else {
            match DictationBinding::parse(&self.voice.snippet_binding_input) {
                Ok(binding) => Some(binding),
                Err(error) => {
                    self.voice.status = error;
                    return;
                }
            }
        };
        let message = if clear {
            "模板快捷键已关闭。"
        } else {
            "模板快捷键已保存。"
        };
        if self.save_voice_option(message, |path| save_snippet_hotkey(path, binding)) {
            self.voice.snippet_binding_input =
                binding.map(|key| key.canonical()).unwrap_or_default();
        }
    }

    pub(super) fn voice_templates_page(&mut self, ui: &mut Ui<'_>) {
        if self.voice.template.is_some() {
            self.template_editor(ui);
            return;
        }

        ui.scroll().fill().children(|ui| {
            ui.column().p(16).gap(12).children(|ui| {
                ui.heading("语音模板");
                ui.text("按住模板键说「插入日报」，松开后插入你准备好的整段文字。");
                ui.card().children(|ui| {
                    ui.column().gap(8).children(|ui| {
                        ui.heading("模板快捷键").text_size(17);
                        let binding = self.voice.settings.snippet_hotkey.map(binding_label);
                        ui.text(format_args!(
                            "当前按键 · {}",
                            binding.as_deref().unwrap_or("未设置")
                        ));
                        ui.text_input(&mut self.voice.snippet_binding_input)
                            .w_fill()
                            .placeholder("例如 MOUSE4、F10 或 right ctrl");
                        ui.row().flex_wrap().gap(8).children(|ui| {
                            self.binding_detect_button(ui, BindingTarget::Template);
                            let detecting = self.voice.detection.is_some();
                            if ui
                                .button("保存")
                                .disabled(
                                    detecting || self.voice.snippet_binding_input.trim().is_empty(),
                                )
                                .clicked()
                            {
                                self.save_template_binding(false);
                            }
                            if ui
                                .button("关闭快捷键")
                                .disabled(detecting || binding.is_none())
                                .clicked()
                            {
                                self.save_template_binding(true);
                            }
                        });
                    });
                });
                ui.row()
                    .w_fill()
                    .gap(8)
                    .items_center()
                    .justify_between()
                    .children(|ui| {
                        ui.heading("模板列表").text_size(17);
                        if ui.button("新建模板").primary().clicked() {
                            self.voice.template = Some(TemplateDraft::default());
                            self.voice.status.clear();
                        }
                    });
                if self.voice.settings.snippets.is_empty() {
                    ui.text("还没有模板。点「新建模板」填写口令和要插入的文字。");
                }
                let mut edit = None;
                let mut remove = None;
                for (trigger, body) in &self.voice.settings.snippets {
                    ui.key(trigger, |ui| {
                        ui.card().children(|ui| {
                            ui.column().gap(6).children(|ui| {
                                ui.text(trigger);
                                if body.bytes().all(|byte| byte == b' ') {
                                    ui.text(format_args!("{} 个半角空格", body.len())).text_sm();
                                } else {
                                    ui.text(body.lines().next().unwrap_or(body))
                                        .w_fill()
                                        .truncate()
                                        .text_sm();
                                }
                                ui.row().flex_wrap().gap(8).children(|ui| {
                                    if ui.button("编辑").clicked() {
                                        edit = Some(TemplateDraft {
                                            previous: Some(trigger.clone()),
                                            trigger: trigger.clone(),
                                            body: body.clone(),
                                        });
                                    }
                                    if ui.button("删除").clicked() {
                                        remove = Some(trigger.clone());
                                    }
                                });
                            });
                        });
                    });
                }
                if let Some(draft) = edit {
                    self.voice.detection = None;
                    self.voice.template = Some(draft);
                    self.voice.status.clear();
                }
                if let Some(trigger) = remove {
                    self.save_voice_option("模板已删除。", |path| {
                        save_voice_template(path, None, &trigger, "")
                    });
                }
            });
        });
    }

    fn template_editor(&mut self, ui: &mut Ui<'_>) {
        let mut save = false;
        let mut cancel = false;
        let Some(draft) = self.voice.template.as_mut() else {
            return;
        };
        ui.column().fill().p(16).gap(10).children(|ui| {
            ui.heading(if draft.previous.is_some() {
                "编辑语音模板"
            } else {
                "新建语音模板"
            });
            ui.scroll().fill().children(|ui| {
                ui.column().w_fill().gap(8).children(|ui| {
                    ui.text("口令");
                    ui.text_input(&mut draft.trigger)
                        .w_fill()
                        .placeholder("例如：插入日报模板");
                    ui.text("展开内容");
                    crate::multiline::multiline(ui, &mut draft.body, 10, "可包含多行文字");
                    if !draft.body.is_empty() && draft.body.bytes().all(|byte| byte == b' ') {
                        ui.text(format_args!("{} 个半角空格", draft.body.len()))
                            .text_sm();
                    }
                    if !self.voice.status.is_empty() {
                        ui.text(&self.voice.status);
                    }
                });
            });
            ui.row().flex_wrap().gap(8).children(|ui| {
                let delete = draft.previous.is_some() && draft.body.is_empty();
                save = ui
                    .button(if delete {
                        "删除此模板"
                    } else {
                        "保存语音模板"
                    })
                    .primary()
                    .disabled(draft.trigger.trim().is_empty() || !delete && draft.body.is_empty())
                    .clicked();
                cancel = ui.button("取消").clicked();
            });
        });
        if save {
            let draft = self.voice.template.take().expect("template editor is open");
            let body = draft.body.as_str();
            let message = if body.is_empty() {
                "语音模板已删除。"
            } else {
                "语音模板已保存。"
            };
            if !self.save_voice_option(message, |path| {
                save_voice_template(path, draft.previous.as_deref(), &draft.trigger, body)
            }) {
                self.voice.template = Some(draft);
            }
        } else if cancel {
            self.voice.template = None;
            self.voice.status.clear();
        }
    }
}

#[cfg(windows)]
mod detect {
    use std::ffi::c_void;
    use std::iter::once;

    use super::DictationBinding;

    type Hwnd = isize;

    #[link(name = "user32")]
    extern "system" {
        fn GetForegroundWindow() -> Hwnd;
        fn GetWindowThreadProcessId(window: Hwnd, process: *mut u32) -> u32;
        fn GetAsyncKeyState(key: i32) -> i16;
        fn SetPropW(window: Hwnd, property: *const u16, data: *mut c_void) -> i32;
        fn RemovePropW(window: Hwnd, property: *const u16) -> *mut c_void;
    }

    const KEYS: [DictationBinding; 15] = [
        DictationBinding::Mouse4,
        DictationBinding::Mouse5,
        DictationBinding::RightCtrl,
        DictationBinding::FunctionKey(1),
        DictationBinding::FunctionKey(2),
        DictationBinding::FunctionKey(3),
        DictationBinding::FunctionKey(4),
        DictationBinding::FunctionKey(5),
        DictationBinding::FunctionKey(6),
        DictationBinding::FunctionKey(7),
        DictationBinding::FunctionKey(8),
        DictationBinding::FunctionKey(9),
        DictationBinding::FunctionKey(10),
        DictationBinding::FunctionKey(11),
        DictationBinding::FunctionKey(12),
    ];

    fn key_mask() -> u16 {
        KEYS.iter().enumerate().fold(0, |mask, (index, binding)| {
            let vk = match binding {
                DictationBinding::Mouse4 => 0x05,
                DictationBinding::Mouse5 => 0x06,
                binding => binding.vk_code().expect("keyboard binding") as i32,
            };
            mask | (u16::from(unsafe { GetAsyncKeyState(vk) } < 0) << index)
        })
    }

    pub(super) struct Capture {
        window: Hwnd,
        property: Vec<u16>,
        previous_mask: u16,
        selected: Option<usize>,
    }

    impl Capture {
        pub(super) fn start() -> Result<Self, &'static str> {
            let window = unsafe { GetForegroundWindow() };
            let mut process = 0;
            if window == 0
                || unsafe { GetWindowThreadProcessId(window, &mut process) } == 0
                || process != std::process::id()
            {
                return Err("请先切回设置窗口，再识别按键。");
            }
            let property: Vec<u16> = "LocalDictation.HotkeyDetection"
                .encode_utf16()
                .chain(once(0))
                .collect();
            // Keep the runtime hook from consuming supported input during capture.
            let marked = unsafe {
                SetPropW(
                    window,
                    property.as_ptr(),
                    std::ptr::dangling_mut::<c_void>(),
                )
            };
            if marked == 0 {
                return Err("无法启动按键识别。");
            }
            Ok(Self {
                window,
                property,
                previous_mask: key_mask(),
                selected: None,
            })
        }

        pub(super) fn poll(&mut self) -> Result<Option<DictationBinding>, &'static str> {
            if unsafe { GetForegroundWindow() } != self.window {
                return Err("设置窗口已失去焦点，按键识别已取消。");
            }
            let mask = key_mask();
            if let Some(index) = self.selected {
                if mask & (1 << index) == 0 {
                    return Ok(Some(KEYS[index]));
                }
            } else {
                let pressed = mask & !self.previous_mask;
                if pressed != 0 {
                    self.selected = Some(pressed.trailing_zeros() as usize);
                }
            }
            self.previous_mask = mask;
            Ok(None)
        }
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            unsafe { RemovePropW(self.window, self.property.as_ptr()) };
        }
    }
}

#[cfg(not(windows))]
mod detect {
    use super::DictationBinding;

    pub(super) struct Capture;

    impl Capture {
        pub(super) fn start() -> Result<Self, &'static str> {
            Err("当前平台请直接输入快捷键。")
        }

        pub(super) fn poll(&mut self) -> Result<Option<DictationBinding>, &'static str> {
            Ok(None)
        }
    }
}

#[test]
fn unrelated_save_preserves_drafts_and_invalid_idle_is_not_written() {
    let root = std::env::temp_dir().join(format!(
        "ld-drafts-{}",
        ld_core::utterance_store::next_uuid_hex()
    ));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("settings.toml");
    let mut app = SettingsApp::open_with_settings(root.join("db.sqlite3"), &path);
    app.voice.server_port_input = "8822".into();
    app.voice.idle_input = "400".into();
    app.voice.silence_seconds = "2.3".into();
    app.voice.snippet_binding_input = "F4".into();
    app.general.binding_input = "F10".into();
    save_indicator_opacity(&path, 0.5).unwrap();
    assert!(app.save_voice_option("ok", |p| save_boolean_setting(p, "speech_stop", true)));
    assert_eq!(app.voice.opacity_percent, 50);
    assert_eq!(app.voice.server_port_input, "8822");
    assert_eq!(app.voice.idle_input, "400");
    assert_eq!(app.voice.silence_seconds, "2.3");
    assert_eq!(app.voice.snippet_binding_input, "F4");
    assert_eq!(app.general.binding_input, "F10");
    app.save_idle();
    let original = std::fs::read(&path).unwrap();
    for invalid in ["abc", "", "0", "86401"] {
        app.voice.idle_input = invalid.into();
        app.save_idle();
        assert!(app.voice.saved_until.is_none());
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }
    assert_eq!(read_voice_settings(&path).unwrap().server_idle_seconds, 400);
    assert_eq!(app.voice.server_port_input, "8822");
    std::fs::remove_dir_all(root).unwrap();
}
