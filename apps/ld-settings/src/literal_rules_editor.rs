use std::collections::BTreeMap;
use std::path::Path;

use cpui::Ui;

pub(super) struct LiteralRulesEditor {
    rules: BTreeMap<String, String>,
    source: String,
    result: String,
    status: String,
}

impl LiteralRulesEditor {
    pub(super) fn open(path: &Path) -> Self {
        let mut editor = Self {
            rules: BTreeMap::new(),
            source: String::new(),
            result: String::new(),
            status: String::new(),
        };
        editor.reload(path);
        editor
    }

    fn reload(&mut self, path: &Path) {
        match ld_core::literal_rules::read(path) {
            Ok(rules) => self.rules = rules,
            Err(error) => self.status = format!("读取失败：{error}"),
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui<'_>, path: &Path) -> bool {
        let mut back = false;
        let mut remove = None;
        ui.column().fill().p(16).gap(10).children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .children(|ui| {
                    ui.heading("文本替换");
                    back = ui.button("返回个人词库").clicked();
                });
            ui.text("改写已经识别出来的文字，例如把「空格 杠 空格」换成短横线。␣ 表示一个空格。")
                .text_sm();
            ui.scroll().fill().children(|ui| {
                ui.column().w_fill().gap(8).children(|ui| {
                    ui.card().children(|ui| {
                        ui.column().w_fill().gap(6).children(|ui| {
                            ui.text("原文");
                            ui.text_input(&mut self.source)
                                .w_fill()
                                .placeholder("例如：␣-␣（实际输入空格）");
                            ui.text("替换为");
                            if !self.source.is_empty() {
                                ui.text("规则草稿，点击「保存规则」生效。").text_sm();
                            }
                            ui.text_input(&mut self.result)
                                .w_fill()
                                .placeholder("例如：-");
                            if ui
                                .button("保存规则")
                                .primary()
                                .disabled(self.source.is_empty())
                                .clicked()
                            {
                                match ld_core::literal_rules::save(
                                    path,
                                    &self.source,
                                    Some(&self.result),
                                ) {
                                    Ok(()) => {
                                        self.status = "规则已保存".into();
                                        self.source.clear();
                                        self.result.clear();
                                        self.reload(path);
                                    }
                                    Err(error) => self.status = format!("保存失败：{error}"),
                                }
                            }
                            if !self.status.is_empty() {
                                ui.text(&self.status).text_sm();
                            }
                        });
                    });
                    for (source, result) in &self.rules {
                        ui.row().w_fill().items_center().gap(8).children(|ui| {
                            let from = source.replace(' ', "␣");
                            let to = if result.is_empty() {
                                "空文本".into()
                            } else {
                                result.replace(' ', "␣")
                            };
                            ui.text(format_args!("{from} → {to}")).w_fill().truncate();
                            if ui.button("编辑").clicked() {
                                self.source.clone_from(source);
                                self.result.clone_from(result);
                            }
                            if ui.button("删除").clicked() {
                                remove = Some(source.clone());
                            }
                        });
                    }
                });
            });
        });
        if let Some(source) = remove {
            match ld_core::literal_rules::save(path, &source, None) {
                Ok(()) => {
                    self.status = "规则已删除".into();
                    if self.source == source {
                        self.source.clear();
                        self.result.clear();
                    }
                    self.reload(path);
                }
                Err(error) => self.status = format!("删除失败：{error}"),
            }
        }
        back
    }
}
