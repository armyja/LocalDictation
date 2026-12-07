package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"

	"github.com/egoist/mygo"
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
	SilenceMs int            `json:"silence_ms,omitempty"`
	Operation string         `json:"operation,omitempty"`
	Request   lexiconRequest `json:"request,omitempty"`
}

type correctionSuggestion struct {
	Wrong string `json:"wrong"`
	Right string `json:"right"`
}

type settingsUpdate struct {
	Action                string                `json:"action"`
	Selected              string                `json:"selected"`
	Page                  string                `json:"page"`
	Groups                *[]wordGroup          `json:"groups"`
	Candidate             *correctionSuggestion `json:"candidate"`
	Message               string                `json:"message"`
	Error                 string                `json:"error"`
	Dictionary            *lexiconReply         `json:"dictionary"`
	JoinSpacedUppercase   *bool                 `json:"join_spaced_uppercase"`
	DictationMode         string                `json:"dictation_mode"`
	ToggleSilenceAutoStop *bool                 `json:"toggle_silence_auto_stop"`
	ToggleSilenceMs       *int                  `json:"toggle_silence_ms"`
	Snippets              map[string]string     `json:"snippets"`
	SnippetHotkey         string                `json:"snippet_hotkey"`
	DetectingHotkey       *bool                 `json:"detecting_hotkey"`
	DetectingTarget       string                `json:"detecting_target"`
}

type settingsWindow struct {
	page                  string
	selected              string
	joinSpacedUppercase   bool
	dictationMode         string
	toggleSilenceAutoStop bool
	toggleSilenceMs       float64
	snippets              map[string]string
	snippetHotkey         string
	snippetTrigger        string
	snippetText           string
	detectingTarget       string
	detectingHotkey       bool
	message               string
	busy                  bool
	confirmUndo           bool
	candidate             *correctionSuggestion
	dictionary            lexiconWindow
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
		joinSpacedUppercase:   initial.JoinSpacedUppercase != nil && *initial.JoinSpacedUppercase,
		dictationMode:         initial.DictationMode,
		toggleSilenceAutoStop: initial.ToggleSilenceAutoStop != nil && *initial.ToggleSilenceAutoStop,
		toggleSilenceMs:       1200,
		snippets:              initial.Snippets,
		snippetHotkey:         initial.SnippetHotkey,
		dictionary:            lexiconWindow{groups: valueOrEmpty(initial.Groups), message: initial.Error},
	}
	if view.page == "" {
		view.page = "keys"
	}
	if view.dictationMode == "" {
		view.dictationMode = "hold"
	}
	if initial.ToggleSilenceMs != nil {
		view.toggleSilenceMs = float64(*initial.ToggleSilenceMs)
	}
	if view.snippets == nil {
		view.snippets = map[string]string{}
	}
	view.dictionary.sendRequest = func(request lexiconRequest) {
		view.send(settingsRequest{Action: "dictionary", Request: request})
	}
	mygo.App.WhenReady(func() {
		window := mygo.NewWindow(mygo.WindowOptions{
			Title: "LocalDictation · 设置",
			Width: 980, Height: 700, MinWidth: 920, MinHeight: 640,
			Content: ui.View(view.render),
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
		v.joinSpacedUppercase = *update.JoinSpacedUppercase
	}
	if update.DictationMode != "" {
		v.dictationMode = update.DictationMode
	}
	if update.ToggleSilenceAutoStop != nil {
		v.toggleSilenceAutoStop = *update.ToggleSilenceAutoStop
	}
	if update.ToggleSilenceMs != nil {
		v.toggleSilenceMs = float64(*update.ToggleSilenceMs)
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
}

func (v *settingsWindow) render(c *ui.Context) {
	ui.Row(c).Gap(0).Children(func() {
		ui.Column(c.Key("sidebar")).Padding(18).Gap(8).Width(188).Children(func() {
			ui.Text(c, "LocalDictation").FontSize(20)
			ui.Text(c, "设置").FontSize(15)
			v.navButton(c, "keys", "听写键")
			v.navButton(c, "dictionary", "个人词库")
			v.navButton(c, "templates", "语音模板")
			v.navButton(c, "correction", "改字建议")
			v.navButton(c, "files", "数据管理")
		})
		ui.Column(c.Key("settings-content")).Padding(24).Gap(12).Children(func() {
			switch v.page {
			case "keys":
				v.renderKeys(c)
			case "dictionary":
				v.dictionary.render(c)
			case "templates":
				v.renderTemplates(c)
			case "correction":
				v.renderCorrection(c)
			case "files":
				v.renderFiles(c)
			default:
				ui.Text(c, "选择左侧设置项目。")
			}
			if v.message != "" {
				ui.Text(c, v.message)
			}
		})
	})
}

func (v *settingsWindow) navButton(c *ui.Context, page, label string) {
	if ui.Button(c.Key("nav-"+page), label).Disabled(v.busy).Clicked() {
		v.page = page
		v.message = ""
		if page == "correction" {
			v.send(settingsRequest{Action: "candidate_refresh"})
		}
		if page == "dictionary" {
			v.dictionary.send(lexiconRequest{Action: "reload"})
		}
	}
}

func (v *settingsWindow) renderKeys(c *ui.Context) {
	ui.Text(c, "听写键").FontSize(24)
	ui.Text(c, "选择听写键的触发方式，保存后立即生效。")
	ui.Text(c, "当前听写键  "+v.selected).FontSize(16)
	if ui.Button(c.Key("detect-hotkey"), map[bool]string{true: "取消按键识别", false: "点击后按下要绑定的按键"}[v.detectingHotkey]).Disabled(v.busy).Clicked() {
		v.send(settingsRequest{Action: "detect_hotkey", Enabled: !v.detectingHotkey, Target: "dictation"})
	}
	ui.Row(c).Gap(8).Children(func() {
		if ui.Button(c.Key("mode-hold"), map[bool]string{true: "✓ 按住说话（默认）", false: "按住说话（默认）"}[v.dictationMode == "hold"]).Disabled(v.busy || v.dictationMode == "hold").Clicked() {
			v.send(settingsRequest{Action: "save_dictation_mode", Mode: "hold"})
		}
		if ui.Button(c.Key("mode-toggle"), map[bool]string{true: "✓ 按一下开始，再按一下停止", false: "按一下开始，再按一下停止"}[v.dictationMode == "toggle"]).Disabled(v.busy || v.dictationMode == "toggle").Clicked() {
			v.send(settingsRequest{Action: "save_dictation_mode", Mode: "toggle"})
		}
	})
	ui.Text(c, "按住模式松开后定稿；开关模式按一次开始录音、再按一次结束并定稿。")
	ui.Row(c).Gap(12).AlignItems(ui.Center).Children(func() {
		if ui.Checkbox(c.Key("toggle-silence-auto-stop"), &v.toggleSilenceAutoStop, "静音后自动结束").Disabled(v.busy || v.dictationMode != "toggle").Changed() {
			v.send(settingsRequest{Action: "save_toggle_silence", Enabled: v.toggleSilenceAutoStop,
				SilenceMs: int(v.toggleSilenceMs)})
		}
		ui.NumberInput(c.Key("toggle-silence-ms"), &v.toggleSilenceMs, 800, 1800, 100).
			Label("静音时长（毫秒）").Disabled(v.busy || v.dictationMode != "toggle")
		if ui.Button(c.Key("save-toggle-silence-ms"), "保存时长").Disabled(v.busy || v.dictationMode != "toggle").Clicked() {
			v.send(settingsRequest{Action: "save_toggle_silence", Enabled: v.toggleSilenceAutoStop,
				SilenceMs: int(v.toggleSilenceMs)})
		}
	})
	ui.Text(c, "仅开关模式生效：检测到说话后，连续静音达到阈值就自动定稿；默认关闭，阈值可设 800–1800 毫秒。")
	ui.Text(c, "支持 MOUSE4、MOUSE5、F1–F12 和右 Ctrl。字母、数字、Enter、Esc 等会保留正常输入，不作为全局听写键。")
	ui.Text(c, "识别和词库处理都在本机完成。")
	if ui.Checkbox(c, &v.joinSpacedUppercase, "合并空格分开的连续大写字母（X Y Z → XYZ）").Disabled(v.busy).Changed() {
		v.send(settingsRequest{Action: "save_option", Key: "join_spaced_uppercase", Enabled: v.joinSpacedUppercase})
	}
	ui.Text(c, "只合并单独分隔的大写字母；普通单词和小写字母不会改动。")
	if ui.Button(c.Key("save-hotkey"), "保存听写键").Disabled(v.busy).Clicked() {
		v.send(settingsRequest{Action: "save_hotkey", Key: v.selected})
	}
}

func (v *settingsWindow) renderFiles(c *ui.Context) {
	ui.Text(c, "数据管理").FontSize(24)
	ui.Text(c, "词条、热词和自动替换都在“个人词库”管理，日常使用不需要编辑配置文件。")
	ui.Text(c, "个人词库可以导出后带到离线电脑；数据文件保存在本机。")
	ui.Row(c).Gap(10).Children(func() {
		if ui.Button(c.Key("open-folder"), "打开数据文件夹").Disabled(v.busy).Clicked() {
			v.send(settingsRequest{Action: "open_folder"})
		}
	})
	ui.Row(c).Gap(10).Children(func() {
		if ui.Button(c.Key("import"), "导入个人词库").Disabled(v.busy).Clicked() {
			v.send(settingsRequest{Action: "import_lexicon"})
		}
		if !v.confirmUndo {
			if ui.Button(c.Key("undo-import"), "撤销最近导入").Disabled(v.busy).Clicked() {
				v.confirmUndo = true
			}
		} else {
			ui.Text(c, "确定撤销最近一次词库导入？")
			if ui.Button(c.Key("confirm-undo-import"), "确认撤销").Disabled(v.busy).Clicked() {
				v.confirmUndo = false
				v.send(settingsRequest{Action: "undo_import"})
			}
			if ui.Button(c.Key("cancel-undo-import"), "保留词库").Disabled(v.busy).Clicked() {
				v.confirmUndo = false
			}
		}
	})
}

func (v *settingsWindow) renderTemplates(c *ui.Context) {
	ui.Text(c, "语音模板").FontSize(24)
	ui.Text(c, "按住模板键说出口令，就会插入对应长文本。口令和内容都可以在这里维护。")
	keyLabel := v.snippetHotkey
	if keyLabel == "" {
		keyLabel = "未设置"
	}
	if v.detectingHotkey && v.detectingTarget == "snippet" {
		keyLabel = "正在识别…"
	}
	ui.Text(c, "模板快捷键  "+keyLabel)
	ui.Row(c).Gap(8).Children(func() {
		label := "识别模板快捷键"
		if v.detectingHotkey && v.detectingTarget == "snippet" {
			label = "取消识别"
		}
		if ui.Button(c.Key("detect-snippet-hotkey"), label).Disabled(v.busy || (v.detectingHotkey && v.detectingTarget != "snippet")).Clicked() {
			v.send(settingsRequest{Action: "detect_hotkey", Enabled: !(v.detectingHotkey && v.detectingTarget == "snippet"), Target: "snippet"})
		}
		if ui.Button(c.Key("save-snippet-hotkey"), "保存模板快捷键").Disabled(v.busy || v.snippetHotkey == "").Clicked() {
			v.send(settingsRequest{Action: "save_snippet_hotkey", Key: v.snippetHotkey})
		}
		if ui.Button(c.Key("clear-snippet-hotkey"), "关闭模板快捷键").Disabled(v.busy || v.snippetHotkey == "").Clicked() {
			v.send(settingsRequest{Action: "save_snippet_hotkey", Key: ""})
		}
	})
	if len(v.snippets) == 0 {
		ui.Text(c, "还没有模板。")
	} else {
		for trigger, body := range v.snippets {
			ui.Row(c).Gap(8).Children(func() {
				ui.Text(c, trigger+" → "+body)
				if ui.Button(c.Key("edit-snippet-"+trigger), "编辑").Disabled(v.busy).Clicked() {
					v.snippetTrigger, v.snippetText = trigger, body
				}
				if ui.Button(c.Key("remove-snippet-"+trigger), "删除").Disabled(v.busy).Clicked() {
					v.send(settingsRequest{Action: "save_snippet", Trigger: trigger})
				}
			})
		}
	}
	ui.TextInput(c.Key("snippet-trigger"), &v.snippetTrigger).Width(450).Placeholder("口令，例如：插入日报模板").Disabled(v.busy)
	ui.TextArea(c.Key("snippet-text"), &v.snippetText).Width(600).Height(100).Placeholder("要展开的文字，可包含换行").Disabled(v.busy)
	if ui.Button(c.Key("save-snippet"), "保存语音模板").Disabled(v.busy).Clicked() {
		v.send(settingsRequest{Action: "save_snippet", Trigger: v.snippetTrigger, Text: v.snippetText})
	}
}

func (v *settingsWindow) renderCorrection(c *ui.Context) {
	ui.Text(c, "改字建议").FontSize(24)
	if v.candidate == nil {
		ui.Text(c, "最近没有待确认的改字建议。")
		if ui.Button(c.Key("refresh-candidate"), "重新检查").Disabled(v.busy).Clicked() {
			v.send(settingsRequest{Action: "candidate_refresh"})
		}
		return
	}
	ui.Text(c, "识别文字  "+shortText(v.candidate.Wrong, 64))
	ui.Text(c, "改成了  "+shortText(v.candidate.Right, 64))
	ui.Text(c, "确认后会把这条规则加入个人词库。")
	ui.Row(c).Gap(10).Children(func() {
		if ui.Button(c.Key("learn-candidate"), "记住这次改字").Disabled(v.busy).Clicked() {
			v.send(settingsRequest{Action: "candidate_learn"})
		}
		if ui.Button(c.Key("ignore-candidate"), "忽略").Disabled(v.busy).Clicked() {
			v.send(settingsRequest{Action: "candidate_ignore"})
		}
	})
}
