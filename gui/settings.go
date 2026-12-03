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
	Enabled   bool           `json:"enabled,omitempty"`
	Operation string         `json:"operation,omitempty"`
	Request   lexiconRequest `json:"request,omitempty"`
}

type correctionSuggestion struct {
	Wrong string `json:"wrong"`
	Right string `json:"right"`
}

type settingsUpdate struct {
	Action              string                `json:"action"`
	Selected            string                `json:"selected"`
	Page                string                `json:"page"`
	Groups              *[]wordGroup          `json:"groups"`
	Candidate           *correctionSuggestion `json:"candidate"`
	Message             string                `json:"message"`
	Error               string                `json:"error"`
	Dictionary          *lexiconReply         `json:"dictionary"`
	JoinSpacedUppercase *bool                 `json:"join_spaced_uppercase"`
	DetectingHotkey     *bool                 `json:"detecting_hotkey"`
}

type settingsWindow struct {
	page                string
	selected            string
	joinSpacedUppercase bool
	detectingHotkey     bool
	message             string
	busy                bool
	confirmUndo         bool
	candidate           *correctionSuggestion
	dictionary          lexiconWindow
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
		joinSpacedUppercase: initial.JoinSpacedUppercase != nil && *initial.JoinSpacedUppercase,
		dictionary:          lexiconWindow{groups: valueOrEmpty(initial.Groups), message: initial.Error},
	}
	if view.page == "" {
		view.page = "keys"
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
		v.selected = update.Selected
		v.detectingHotkey = false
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
	if update.DetectingHotkey != nil {
		v.detectingHotkey = *update.DetectingHotkey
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
			v.navButton(c, "correction", "改字建议")
			v.navButton(c, "files", "数据与配置")
		})
		ui.Column(c.Key("settings-content")).Padding(24).Gap(12).Children(func() {
			switch v.page {
			case "keys":
				v.renderKeys(c)
			case "dictionary":
				v.dictionary.render(c)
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
	ui.Text(c, "按住侧键说话，松开后完成这一段听写。")
	ui.Text(c, "当前听写键  "+v.selected).FontSize(16)
	ui.Row(c).Gap(10).Children(func() {
		for _, key := range []string{"MOUSE5", "MOUSE4", "F8", "right ctrl"} {
			if ui.Button(c.Key("key-"+key), key).Disabled(v.busy).Clicked() {
				v.selected = key
			}
		}
	})
	if ui.Button(c.Key("detect-hotkey"), map[bool]string{true: "取消识别侧键", false: "识别侧键"}[v.detectingHotkey]).Disabled(v.busy).Clicked() {
		v.send(settingsRequest{Action: "detect_hotkey", Enabled: !v.detectingHotkey})
	}
	ui.Text(c, "点击后按一下 MOUSE4 或 MOUSE5；其他时候侧键照常触发语音输入。")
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
	ui.Text(c, "数据与配置").FontSize(24)
	ui.Text(c, "听写设置保存在本机，个人词库可导出后带到离线电脑。")
	ui.Row(c).Gap(10).Children(func() {
		if ui.Button(c.Key("open-config"), "编辑 TOML 配置").Disabled(v.busy).Clicked() {
			v.send(settingsRequest{Action: "open_config"})
		}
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
