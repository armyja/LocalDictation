//! Settings navigation. Runtime status and saved preferences are intentionally distinct.
use super::*;
use cpui::IconName;
use ld_core::voice_settings::DictationMode;

pub fn window_options() -> cpui::Options {
    cpui::Options::new("LocalDictation 设置")
        .size(960, 680)
        .min_size(700, 540)
        .themes(
            cpui::Theme::light().with_accent(cpui::Color::hex(0x116b62)),
            cpui::Theme::dark().with_accent(cpui::Color::hex(0x56d3bd)),
        )
}

impl SettingsApp {
    pub(super) fn sidebar(&mut self, ui: &mut Ui<'_>) {
        ui.column().w(176).h_fill().p(12).gap(4).children(|ui| {
            ui.heading("LocalDictation").text_size(17);
            ui.sidebar_item(&mut self.page, Page::Overview, "概览")
                .icon(IconName::Home);
            ui.sidebar_label("听写");
            ui.sidebar_item(&mut self.page, Page::DictationKeys, "听写键")
                .icon(IconName::Keyboard);
            ui.sidebar_item(&mut self.page, Page::General, "通用")
                .icon(IconName::Settings);
            ui.sidebar_label("我的内容");
            ui.sidebar_item(&mut self.page, Page::Lexicon, "个人词库")
                .icon(IconName::List);
            ui.sidebar_item(&mut self.page, Page::LiteralRules, "文本替换")
                .icon(IconName::Replace);
            ui.sidebar_item(&mut self.page, Page::VoiceTemplates, "语音模板")
                .icon(IconName::FileText);
            ui.sidebar_item(&mut self.page, Page::Transfer, "导入/导出")
                .icon(IconName::ArrowLeftRight);
            ui.spacer();
            ui.sidebar_label("更多");
            ui.sidebar_item(&mut self.page, Page::Server, "本机服务")
                .icon(IconName::Server);
            ui.sidebar_item(&mut self.page, Page::About, "关于")
                .icon(IconName::Info);
        });
    }

    pub(super) fn overview(&mut self, ui: &mut Ui<'_>) {
        let cfg = &self.voice.settings;
        let saved = (cfg.hotkey, cfg.mode);
        let live = self.live_status();
        let (binding, mode) = live.map(|s| (s.binding, s.mode)).unwrap_or(saved);
        let differs = (binding, mode) != saved;
        let key = super::voice_pages::binding_label(binding);
        let (guide, tip) = self.overview_hint();
        let action = match mode {
            DictationMode::Hold => "按住说话，松开定稿".to_owned(),
            DictationMode::Toggle
                if !differs && cfg.toggle_silence_auto_stop && !cfg.long_dictation =>
            {
                format!(
                    "按一次开始，静音 {} 秒后自动定稿",
                    cfg.toggle_silence_ms as f64 / 1000.
                )
            }
            DictationMode::Toggle => "按一次开始，再按一次定稿".to_owned(),
        };
        ui.scroll().fill().children(|ui| {
            ui.column().w_fill().p(24).gap(16).children(|ui| {
                ui.heading("概览");
                ui.text(self.runtime_label(false));
                ui.card().children(|ui| {
                    ui.column().w_fill().gap(10).children(|ui| {
                        ui.text(if live.is_some() {
                            "当前生效的听写键"
                        } else {
                            "已保存的听写键"
                        })
                        .muted()
                        .text_sm();
                        ui.heading(&key).text_size(25);
                        ui.text(&action);
                        if differs {
                            let saved_mode = match saved.1 {
                                DictationMode::Hold => "按住",
                                DictationMode::Toggle => "按次",
                            };
                            ui.text(format!(
                                "已保存 {saved_mode} {}，尚未生效。",
                                saved.0.canonical()
                            ))
                            .text_sm();
                        }
                        ui.row().gap(8).items_center().children(|ui| {
                            if ui
                                .button("更改听写键")
                                .icon(IconName::Keyboard)
                                .primary()
                                .clicked()
                            {
                                self.page = Page::DictationKeys;
                            }
                            if ui.button("调整上屏与润色").outline().clicked() {
                                self.page = Page::General;
                            }
                        });
                    });
                });
                ui.heading(guide).text_size(17);
                ui.text(tip);
                ui.card().children(|ui| {
                    ui.column().w_fill().gap(10).children(|ui| {
                        for (label, help, page, icon) in [
                            (
                                "管理词库",
                                "让人名、品牌和缩写更容易被识别。",
                                Page::Lexicon,
                                IconName::List,
                            ),
                            (
                                "设置替换",
                                "把指定的说法换成固定文字。",
                                Page::LiteralRules,
                                IconName::Replace,
                            ),
                            (
                                "创建模板",
                                "用一句口令插入一段常用内容。",
                                Page::VoiceTemplates,
                                IconName::FileText,
                            ),
                        ] {
                            ui.row().items_center().gap(12).children(|ui| {
                                if ui.button(label).icon(icon).outline().clicked() {
                                    self.page = page;
                                }
                                ui.text(help).muted();
                            });
                        }
                    });
                });
            });
        });
    }

    pub(super) fn about_page(&mut self, ui: &mut Ui<'_>) {
        ui.scroll().fill().children(|ui|{
            ui.column().w_fill().p(24).gap(12).children(|ui| {
                ui.heading("LocalDictation");
                ui.text(concat!("Windows x64 · Rust · 组件版本 ",env!("CARGO_PKG_VERSION"))).muted();
                ui.text("本机 CPU 识别中英文。关闭设置后仍可听写，退出请使用系统托盘菜单。");
                ui.heading("模型与许可").text_size(17);
                ui.text("X-ASR 480 ms · sherpa-onnx · Silero VAD");
                ui.text("Rust 代码使用 MIT 许可。第三方组件各自的许可与来源见便携包 licenses 目录。").muted();
                ui.heading("数据与备份").text_size(17);
                ui.text("配置、个人词库与学习记录保存在本机。升级前请退出程序并备份整个数据目录。导出文件可能含个人内容。");
                if let Some(parent)=self.settings_path.as_deref().and_then(Path::parent) {
                    let dir = std::path::absolute(parent).unwrap_or_else(|_| parent.to_owned());
                    ui.text(format_args!("数据目录  {}",dir.display())).text_sm().muted();
                    #[cfg(windows)]
                    if ui.button("打开数据目录").outline().clicked() {
                        self.folder_error = self.settings_path.as_deref().and_then(|path| {
                            ld_core::desktop_folder::open(path).err()
                        });
                    }
                    if let Some(error) = self.folder_error {
                        ui.text(error).text_sm();
                    }
                }
                ui.heading("帮助与反馈").text_size(17);
                ui.text(env!("CARGO_PKG_REPOSITORY")).mono();
                ui.text("提交问题前请移除私人录音、词库和日志中的个人信息。").text_sm().muted();
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overview_and_safe_delete_work_in_both_themes() {
        let dir = std::env::temp_dir().join(ld_core::utterance_store::next_uuid_hex());
        std::fs::create_dir(&dir).unwrap();
        for (i, theme) in [cpui::Theme::light(), cpui::Theme::dark()]
            .into_iter()
            .enumerate()
        {
            let mut app = SettingsApp::open(dir.join(format!("terms-{i}.sqlite3")));
            let mut screen = cpui::Offscreen::new(760., 560., 1.).unwrap();
            let mut ctx = cpui::Context::new(theme);
            for _ in 0..2 {
                ctx.frame(&mut screen, &mut app);
            }
            assert_eq!(app.page, Page::Overview);
            let mut click = |label: &str, app: &mut SettingsApp| {
                let rect = ctx
                    .accessibility()
                    .nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some(label))
                    .and_then(|(_, n)| n.bounds())
                    .unwrap_or_else(|| panic!("missing {label}"));
                let x = ((rect.x0 + rect.x1) / 2.) as f32;
                let y = ((rect.y0 + rect.y1) / 2.) as f32;
                assert!(
                    (0.0..760.).contains(&x) && (0.0..560.).contains(&y),
                    "{label} {rect:?}"
                );
                ctx.input.pointer = Some((x, y));
                ctx.input.pressed = true;
                ctx.input.down = true;
                ctx.frame(&mut screen, app);
                ctx.input.down = false;
                ctx.input.released = true;
                ctx.frame(&mut screen, app);
                ctx.frame(&mut screen, app);
            };
            app.add_term("Quartz").unwrap();
            click("管理词库", &mut app);
            assert_eq!(app.page, Page::Lexicon);
            click("删除", &mut app);
            assert_eq!(app.db.dictionary_counts().unwrap().1, 1);
            click("保留词条", &mut app);
            assert!(app.lexicon.pending_removal.is_none());
            click("删除", &mut app);
            click("确认删除", &mut app);
            assert_eq!(app.db.dictionary_counts().unwrap().1, 0);
            click("关于", &mut app);
            assert_eq!(app.page, Page::About);
            click("本机服务", &mut app);
            assert_eq!(app.page, Page::Server);
            click("听写键", &mut app);
            assert_eq!(app.page, Page::DictationKeys);
            assert!(!ctx
                .accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("保存端口")));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
