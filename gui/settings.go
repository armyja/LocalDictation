package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"

	"github.com/egoist/mygo"
	s "github.com/egoist/mygo/style"
	"github.com/egoist/mygo/ui"
)

type settingsRequest struct {
	Action    string         `json:"action"`
	Page      string         `json:"page,omitempty"`
	Key       string         `json:"key,omitempty"`
	Mode      string         `json:"mode,omitempty"`
	Trigger   string         `json:"trigger,omitempty"`
	Text      string         `json:"text,omitempty"`
	Target    string         `json:"target,omitempty"`
	Enabled   bool           `json:"enabled"`
	Opacity   int            `json:"opacity,omitempty"`
	SilenceMs int            `json:"silence_ms,omitempty"`
	Operation string         `json:"operation,omitempty"`
	Request   lexiconRequest `json:"request,omitempty"`
}

type correctionSuggestion struct {
	Wrong string `json:"wrong"`
	Right string `json:"right"`
}

type settingsUpdate struct {
	Action                    string                `json:"action"`
	Selected                  string                `json:"selected"`
	Page                      string                `json:"page"`
	Groups                    *[]wordGroup          `json:"groups"`
	Candidate                 *correctionSuggestion `json:"candidate"`
	Message                   string                `json:"message"`
	Error                     string                `json:"error"`
	Dictionary                *lexiconReply         `json:"dictionary"`
	RecordingIndicator        *bool                 `json:"recording_indicator"`
	RecordingIndicatorOpacity *int                  `json:"recording_indicator_opacity"`
	JoinSpacedUppercase       *bool                 `json:"join_spaced_uppercase"`
	DictationMode             string                `json:"dictation_mode"`
	ToggleSilenceAutoStop     *bool                 `json:"toggle_silence_auto_stop"`
	ToggleSilenceMs           *int                  `json:"toggle_silence_ms"`
	Snippets                  map[string]string     `json:"snippets"`
	SnippetHotkey             string                `json:"snippet_hotkey"`
	DetectingHotkey           *bool                 `json:"detecting_hotkey"`
	DetectingTarget           string                `json:"detecting_target"`
}

type settingsWindow struct {
	page                            string
	selected                        string
	dictationMode                   string
	snippets                        map[string]string
	snippetHotkey                   string
	detectingTarget                 string
	detectingHotkey                 bool
	message                         string
	busy                            bool
	confirmUndo                     bool
	candidate                       *correctionSuggestion
	dictionary                      lexiconWindow
	revision                        *ui.Signal[uint64]
	joinSpacedSignal                *ui.Signal[bool]
	recordingIndicator              *ui.Signal[bool]
	recordingIndicatorOpacitySignal *ui.Signal[float64]
	toggleSilenceSignal             *ui.Signal[bool]
	toggleSilenceMsSignal           *ui.Signal[float64]
	snippetTriggerSignal            *ui.Signal[string]
	snippetTextSignal               *ui.Signal[string]
}

func runSettings() error {
	scanner := bufio.NewScanner(os.Stdin)
	scanner.Buffer(make([]byte, 4096), 1<<20)
	if !scanner.Scan() {
		return fmt.Errorf("settings state is missing")
	}
	var initial settingsUpdate
	if err := json.Unmarshal(scanner.Bytes(), &initial); err != nil {
		return err
	}
	view := &settingsWindow{
		page: initial.Page, selected: initial.Selected, candidate: initial.Candidate,
		joinSpacedSignal:                ui.NewSignal(initial.JoinSpacedUppercase != nil && *initial.JoinSpacedUppercase),
		recordingIndicator:              ui.NewSignal(initial.RecordingIndicator == nil || *initial.RecordingIndicator),
		recordingIndicatorOpacitySignal: ui.NewSignal(float64(70)),
		dictationMode:                   initial.DictationMode,
		toggleSilenceSignal:             ui.NewSignal(initial.ToggleSilenceAutoStop != nil && *initial.ToggleSilenceAutoStop),
		toggleSilenceMsSignal:           ui.NewSignal(float64(1200)),
		snippetTriggerSignal:            ui.NewSignal(""),
		snippetTextSignal:               ui.NewSignal(""),
		revision:                        ui.NewSignal(uint64(0)),
		snippets:                        initial.Snippets,
		snippetHotkey:                   initial.SnippetHotkey,
		dictionary:                      lexiconWindow{groups: valueOrEmpty(initial.Groups), message: initial.Error},
	}
	if view.page == "" {
		view.page = "keys"
	}
	if view.dictationMode == "" {
		view.dictationMode = "hold"
	}
	if initial.ToggleSilenceMs != nil {
		view.toggleSilenceMsSignal.Set(float64(*initial.ToggleSilenceMs))
	}
	if initial.RecordingIndicatorOpacity != nil {
		view.recordingIndicatorOpacitySignal.Set(float64(*initial.RecordingIndicatorOpacity))
	}
	if view.snippets == nil {
		view.snippets = map[string]string{}
	}
	view.dictionary.sendRequest = func(request lexiconRequest) {
		view.send(settingsRequest{Action: "dictionary", Request: request})
	}
	view.dictionary.ensureSignals()
	mygo.App.WhenReady(func() {
		window := mygo.NewWindow(mygo.WindowOptions{
			Title: "LocalDictation · 设置",
			Width: 980, Height: 700, MinWidth: 920, MinHeight: 640,
			Content: ui.View(func() {
				ui.Dynamic(func() {
					view.revision.Get()
					view.render()
				})
			}),
		})
		go func() {
			for scanner.Scan() {
				var update settingsUpdate
				if err := json.Unmarshal(scanner.Bytes(), &update); err != nil {
					continue
				}
				window.Update(func() {
					view.receive(update)
					if update.Action == "navigate" {
						window.Show()
						window.Focus()
					}
				})
			}
			window.Update(func() { mygo.App.Quit() })
		}()
	})
	return mygo.App.Run()
}

func valueOrEmpty(groups *[]wordGroup) []wordGroup {
	if groups == nil {
		return []wordGroup{}
	}
	return *groups
}

func (v *settingsWindow) send(request settingsRequest) {
	if v.busy {
		return
	}
	v.busy = true
	v.message = ""
	if err := json.NewEncoder(os.Stdout).Encode(request); err != nil {
		v.busy = false
		v.message = "无法连接听写程序。"
	}
	v.refresh()
}

func (v *settingsWindow) refresh() {
	v.revision.Set(v.revision.Peek() + 1)
}

func (v *settingsWindow) receive(update settingsUpdate) {
	if update.Action == "key_detected" {
		if update.DetectingTarget == "snippet" {
			v.snippetHotkey = update.Selected
		} else {
			v.selected = update.Selected
		}
		v.detectingHotkey = false
		v.detectingTarget = ""
		v.busy = false
		v.message = "识别到 " + update.Selected + "，点击保存后生效。"
		v.refresh()
		return
	}
	v.busy = false
	v.message = update.Message
	if update.Error != "" {
		v.message = update.Error
	}
	if update.Selected != "" {
		v.selected = update.Selected
	}
	if update.JoinSpacedUppercase != nil {
		v.joinSpacedSignal.Set(*update.JoinSpacedUppercase)
	}
	if update.RecordingIndicator != nil {
		v.recordingIndicator.Set(*update.RecordingIndicator)
	}
	if update.RecordingIndicatorOpacity != nil {
		v.recordingIndicatorOpacitySignal.Set(float64(*update.RecordingIndicatorOpacity))
	}
	if update.DictationMode != "" {
		v.dictationMode = update.DictationMode
	}
	if update.ToggleSilenceAutoStop != nil {
		v.toggleSilenceSignal.Set(*update.ToggleSilenceAutoStop)
	}
	if update.ToggleSilenceMs != nil {
		v.toggleSilenceMsSignal.Set(float64(*update.ToggleSilenceMs))
	}
	if update.Snippets != nil {
		v.snippets = update.Snippets
	}
	if update.DetectingHotkey != nil {
		v.detectingHotkey = *update.DetectingHotkey
	}
	if update.DetectingTarget != "" {
		v.detectingTarget = update.DetectingTarget
	}
	if update.SnippetHotkey != "" || update.Message == "模板快捷键已关闭" {
		v.snippetHotkey = update.SnippetHotkey
	}
	if update.Page != "" {
		v.page = update.Page
	}
	if update.Groups != nil {
		v.dictionary.groups = *update.Groups
		v.dictionary.editing = false
		v.dictionary.removing = false
		v.dictionary.previewed = false
	}
	if update.Action == "candidate" {
		v.candidate = update.Candidate
	}
	if update.Dictionary != nil {
		v.dictionary.receive(*update.Dictionary)
	}
	v.refresh()
}

func (v *settingsWindow) render() {
	ui.Row().Style(s.Gap(0)).Children(func() {
		ui.Column().Key("sidebar").Style(s.Padding(18), s.Gap(8), s.Width(188)).Children(func() {
			ui.Text("LocalDictation").Style(s.FontSize(20))
			ui.Text("设置").Style(s.FontSize(15))
			v.navButton("keys", "听写键")
			v.navButton("dictionary", "个人词库")
			v.navButton("templates", "语音模板")
			v.navButton("correction", "改字建议")
			v.navButton("files", "数据管理")
		})
		ui.Column().Key("settings-content").Style(s.Padding(24), s.Gap(12)).Children(func() {
			switch v.page {
			case "keys":
				v.renderKeys()
			case "dictionary":
				// The dictionary editor has its own state signal. Keep its subtree
				// subscribed while embedded in Settings, just as runLexicon does.
				v.dictionary.ensureSignals()
				ui.Dynamic(func() {
					v.dictionary.revision.Get()
					v.dictionary.render()
				})
			case "templates":
				v.renderTemplates()
			case "correction":
				v.renderCorrection()
			case "files":
				v.renderFiles()
			default:
				ui.Text("选择左侧设置项目。")
			}
			if v.message != "" {
				ui.Text(v.message)
			}
		})
	})
}

func (v *settingsWindow) navButton(page, label string) {
	ui.Button(label).Key("nav-" + page).Disabled(v.busy).OnClick(func() {
		v.page = page
		v.message = ""
		if page == "correction" {
			v.send(settingsRequest{Action: "candidate_refresh"})
		}
		if page == "dictionary" {
			v.dictionary.send(lexiconRequest{Action: "reload"})
		}
		v.refresh()
	})
}

func (v *settingsWindow) renderKeys() {
	ui.Text("听写键").Style(s.FontSize(24))
	ui.Text("选择听写键的触发方式，保存后立即生效。")
	ui.Text("当前听写键  " + v.selected).Style(s.FontSize(16))
	ui.Button(map[bool]string{true: "取消按键识别", false: "点击后按下要绑定的按键"}[v.detectingHotkey]).Key("detect-hotkey").Disabled(v.busy).OnClick(func() {
		v.send(settingsRequest{Action: "detect_hotkey", Enabled: !v.detectingHotkey, Target: "dictation"})
	})
	ui.Row().Style(s.Gap(8)).Children(func() {
		ui.Button(map[bool]string{true: "✓ 按住说话（默认）", false: "按住说话（默认）"}[v.dictationMode == "hold"]).Key("mode-hold").Disabled(v.busy || v.dictationMode == "hold").OnClick(func() {
			v.send(settingsRequest{Action: "save_dictation_mode", Mode: "hold"})
		})
		ui.Button(map[bool]string{true: "✓ 按一下开始，再按一下停止", false: "按一下开始，再按一下停止"}[v.dictationMode == "toggle"]).Key("mode-toggle").Disabled(v.busy || v.dictationMode == "toggle").OnClick(func() {
			v.send(settingsRequest{Action: "save_dictation_mode", Mode: "toggle"})
		})
	})
	ui.Text("按住模式松开后定稿；开关模式按一次开始录音、再按一次结束并定稿。")
	ui.Row().Style(s.Gap(12), s.Align(s.Center)).Children(func() {
		ui.Checkbox(v.toggleSilenceSignal, "静音后自动结束").Key("toggle-silence-auto-stop").
			Disabled(v.busy || v.dictationMode != "toggle").OnChange(func() {
			v.send(settingsRequest{Action: "save_toggle_silence", Enabled: v.toggleSilenceSignal.Peek(),
				SilenceMs: int(v.toggleSilenceMsSignal.Peek())})
		})
		ui.NumberInput(v.toggleSilenceMsSignal, 800, 10000, 100).Key("toggle-silence-ms").
			Label("静音时长（毫秒）").Disabled(v.busy || v.dictationMode != "toggle")
		ui.Button("保存时长").Key("save-toggle-silence-ms").Disabled(v.busy || v.dictationMode != "toggle").OnClick(func() {
			v.send(settingsRequest{Action: "save_toggle_silence", Enabled: v.toggleSilenceSignal.Peek(),
				SilenceMs: int(v.toggleSilenceMsSignal.Peek())})
		})
	})
	ui.Text("仅开关模式生效：检测到说话后，连续静音达到阈值就自动定稿；默认关闭，阈值可设 800–10000 毫秒。")
	ui.Text("支持 MOUSE4、MOUSE5、F1–F12 和右 Ctrl。字母、数字、Enter、Esc 等会保留正常输入，不作为全局听写键。")
	ui.Text("识别和词库处理都在本机完成。")
	ui.Checkbox(v.recordingIndicator, "录音时在鼠标附近显示透明背景动态图标").Key("recording-indicator").
		Disabled(v.busy).OnChange(func() {
		v.send(settingsRequest{Action: "save_option", Key: "recording_indicator",
			Enabled: v.recordingIndicator.Peek()})
	})
	ui.Row().Style(s.Gap(12), s.Align(s.Center)).Children(func() {
		ui.StepSlider(v.recordingIndicatorOpacitySignal, 30, 100, 5).
			Key("recording-indicator-opacity").Label("图标不透明度").Disabled(v.busy)
		ui.Dynamic(func() {
			ui.Text(fmt.Sprintf("%.0f%%", v.recordingIndicatorOpacitySignal.Get())).Style(s.FontSize(16))
		})
		ui.Button("保存透明度").Key("save-indicator-opacity").Disabled(v.busy).OnClick(func() {
			v.send(settingsRequest{Action: "save_indicator_opacity",
				Opacity: int(v.recordingIndicatorOpacitySignal.Peek())})
		})
	})
	ui.Text("默认 70% 不透明度（30% 透明）；数值越低，图标越透明。保存后立即生效。")
	ui.Checkbox(v.joinSpacedSignal, "合并空格分开的连续大写字母（X Y Z → XYZ）").Disabled(v.busy).OnChange(func() {
		v.send(settingsRequest{Action: "save_option", Key: "join_spaced_uppercase",
			Enabled: v.joinSpacedSignal.Peek()})
	})
	ui.Text("只合并单独分隔的大写字母；普通单词和小写字母不会改动。")
	ui.Button("保存听写键").Key("save-hotkey").Disabled(v.busy).OnClick(func() {
		v.send(settingsRequest{Action: "save_hotkey", Key: v.selected})
	})
}

func (v *settingsWindow) renderFiles() {
	ui.Text("数据管理").Style(s.FontSize(24))
	ui.Text("词条、热词和自动替换都在“个人词库”管理，日常使用不需要编辑配置文件。")
	ui.Text("个人词库可以导出后带到离线电脑；数据文件保存在本机。")
	ui.Row().Style(s.Gap(10)).Children(func() {
		ui.Button("打开数据文件夹").Key("open-folder").Disabled(v.busy).OnClick(func() {
			v.send(settingsRequest{Action: "open_folder"})
		})
	})
	ui.Row().Style(s.Gap(10)).Children(func() {
		ui.Button("导入个人词库").Key("import").Disabled(v.busy).OnClick(func() {
			v.send(settingsRequest{Action: "import_lexicon"})
		})
		if !v.confirmUndo {
			ui.Button("撤销最近导入").Key("undo-import").Disabled(v.busy).OnClick(func() {
				v.confirmUndo = true
				v.refresh()
			})
		} else {
			ui.Text("确定撤销最近一次词库导入？")
			ui.Button("确认撤销").Key("confirm-undo-import").Disabled(v.busy).OnClick(func() {
				v.confirmUndo = false
				v.send(settingsRequest{Action: "undo_import"})
			})
			ui.Button("保留词库").Key("cancel-undo-import").Disabled(v.busy).OnClick(func() {
				v.confirmUndo = false
				v.refresh()
			})
		}
	})
}

func (v *settingsWindow) renderTemplates() {
	ui.Text("语音模板").Style(s.FontSize(24))
	ui.Text("按住模板键说出口令，就会插入对应长文本。口令和内容都可以在这里维护。")
	keyLabel := v.snippetHotkey
	if keyLabel == "" {
		keyLabel = "未设置"
	}
	if v.detectingHotkey && v.detectingTarget == "snippet" {
		keyLabel = "正在识别…"
	}
	ui.Text("模板快捷键  " + keyLabel)
	ui.Row().Style(s.Gap(8)).Children(func() {
		label := "识别模板快捷键"
		if v.detectingHotkey && v.detectingTarget == "snippet" {
			label = "取消识别"
		}
		ui.Button(label).Key("detect-snippet-hotkey").Disabled(v.busy || (v.detectingHotkey && v.detectingTarget != "snippet")).OnClick(func() {
			v.send(settingsRequest{Action: "detect_hotkey", Enabled: !(v.detectingHotkey && v.detectingTarget == "snippet"), Target: "snippet"})
		})
		ui.Button("保存模板快捷键").Key("save-snippet-hotkey").Disabled(v.busy || v.snippetHotkey == "").OnClick(func() {
			v.send(settingsRequest{Action: "save_snippet_hotkey", Key: v.snippetHotkey})
		})
		ui.Button("关闭模板快捷键").Key("clear-snippet-hotkey").Disabled(v.busy || v.snippetHotkey == "").OnClick(func() {
			v.send(settingsRequest{Action: "save_snippet_hotkey", Key: ""})
		})
	})
	if len(v.snippets) == 0 {
		ui.Text("还没有模板。")
	} else {
		for trigger, body := range v.snippets {
			ui.Row().Style(s.Gap(8)).Children(func() {
				ui.Text(trigger + " → " + body)
				ui.Button("编辑").Key("edit-snippet-" + trigger).Disabled(v.busy).OnClick(func() {
					v.snippetTriggerSignal.Set(trigger)
					v.snippetTextSignal.Set(body)
					v.refresh()
				})
				ui.Button("删除").Key("remove-snippet-" + trigger).Disabled(v.busy).OnClick(func() {
					v.send(settingsRequest{Action: "save_snippet", Trigger: trigger})
				})
			})
		}
	}
	ui.TextInput(v.snippetTriggerSignal).Placeholder("口令，例如：插入日报模板").Key("snippet-trigger").Style(s.Width(450)).Disabled(v.busy)
	ui.TextArea(v.snippetTextSignal).Placeholder("要展开的文字，可包含换行").Key("snippet-text").Style(s.Width(600), s.Height(100)).Disabled(v.busy)
	ui.Button("保存语音模板").Key("save-snippet").Disabled(v.busy).OnClick(func() {
		v.send(settingsRequest{Action: "save_snippet", Trigger: v.snippetTriggerSignal.Peek(), Text: v.snippetTextSignal.Peek()})
	})
}

func (v *settingsWindow) renderCorrection() {
	ui.Text("改字建议").Style(s.FontSize(24))
	if v.candidate == nil {
		ui.Text("最近没有待确认的改字建议。")
		ui.Button("重新检查").Key("refresh-candidate").Disabled(v.busy).OnClick(func() {
			v.send(settingsRequest{Action: "candidate_refresh"})
		})
		return
	}
	ui.Text("识别文字  " + shortText(v.candidate.Wrong, 64))
	ui.Text("改成了  " + shortText(v.candidate.Right, 64))
	ui.Text("确认后会把这条规则加入个人词库。")
	ui.Row().Style(s.Gap(10)).Children(func() {
		ui.Button("记住这次改字").Key("learn-candidate").Disabled(v.busy).OnClick(func() {
			v.send(settingsRequest{Action: "candidate_learn"})
		})
		ui.Button("忽略").Key("ignore-candidate").Disabled(v.busy).OnClick(func() {
			v.send(settingsRequest{Action: "candidate_ignore"})
		})
	})
}
