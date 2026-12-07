package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"
	"strings"

	"github.com/egoist/mygo"
	"github.com/egoist/mygo/ui"
)

type wordGroup struct {
	Term          string   `json:"term"`
	Automatic     []string `json:"automatic"`
	Candidates    []string `json:"candidates"`
	Abbreviations []string `json:"abbreviations"`
	Configured    []string `json:"configured"`
}

type lexiconRequest struct {
	Action       string      `json:"action"`
	Previous     *wordGroup  `json:"previous,omitempty"`
	Term         string      `json:"term"`
	Automatic    string      `json:"automatic"`
	Candidates   string      `json:"candidates"`
	Abbreviation bool        `json:"abbreviation"`
	Remove       bool        `json:"remove"`
	Move         [][2]string `json:"move,omitempty"`
	Text         string      `json:"text"`
}

type lexiconReply struct {
	Groups    *[]wordGroup
	Conflicts [][2]string
	Error     string
	Message   string
	Preview   string
	Matches   []string
}

type lexiconWindow struct {
	groups        []wordGroup
	abbreviations bool
	editing       bool
	removing      bool
	search        string
	page          int
	draft         lexiconRequest
	pending       lexiconRequest
	busy          bool
	conflicts     [][2]string
	message       string
	sample        string
	result        string
	matches       string
	previewed     bool
	sendRequest   func(lexiconRequest)
}

func runLexicon() error {
	input := bufio.NewReader(os.Stdin)
	read := func() (lexiconReply, error) {
		var reply lexiconReply
		line, err := input.ReadBytes('\n')
		if err != nil {
			return reply, err
		}
		err = json.Unmarshal(line, &reply)
		return reply, err
	}
	initial, err := read()
	if err != nil {
		return err
	}
	view := &lexiconWindow{message: initial.Error}
	if initial.Groups != nil {
		view.groups = *initial.Groups
	}
	mygo.App.WhenReady(func() {
		window := mygo.NewWindow(mygo.WindowOptions{
			Title: "LocalDictation · 个人词库",
			Width: 790, Height: 650, MinWidth: 790, MinHeight: 650,
			Content: ui.View(view.render),
		})
		go func() {
			for {
				reply, err := read()
				if err != nil {
					window.Update(func() { mygo.App.Quit() })
					return
				}
				window.Update(func() { view.receive(reply) })
			}
		}()
	})
	return mygo.App.Run()
}

func (v *lexiconWindow) send(request lexiconRequest) {
	if v.sendRequest != nil {
		v.pending = request
		v.busy = true
		v.sendRequest(request)
		return
	}
	v.pending = request
	v.busy = true
	v.message = ""
	v.conflicts = nil
	if err := json.NewEncoder(os.Stdout).Encode(request); err != nil {
		v.busy = false
		v.message = "无法连接本地词库。"
	}
}

func (v *lexiconWindow) receive(reply lexiconReply) {
	v.busy = false
	v.message = reply.Error
	v.conflicts = reply.Conflicts
	if reply.Groups != nil {
		v.groups = *reply.Groups
		v.editing, v.removing, v.previewed = false, false, false
		v.message = reply.Message
	}
	if v.pending.Action == "preview" && reply.Error == "" && len(reply.Conflicts) == 0 {
		v.result = reply.Preview
		v.matches = strings.Join(reply.Matches, "　/　")
		v.previewed = true
	}
}

func (v *lexiconWindow) edit(group *wordGroup) {
	v.editing, v.removing, v.previewed = true, false, false
	v.message, v.conflicts = "", nil
	v.draft = lexiconRequest{Action: "save", Previous: group, Abbreviation: v.abbreviations}
	if group != nil {
		v.draft.Term = group.Term
		var aliases []string
		for _, alias := range group.Automatic {
			if !contains(group.Abbreviations, alias) {
				aliases = append(aliases, alias)
			}
		}
		v.draft.Automatic = strings.Join(aliases, "\n")
		v.draft.Candidates = strings.Join(group.Candidates, "\n")
	}
}

func contains(items []string, target string) bool {
	for _, item := range items {
		if item == target {
			return true
		}
	}
	return false
}

func (v *lexiconWindow) render(c *ui.Context) {
	ui.Column(c).Padding(24).Gap(12).Children(func() {
		ui.Text(c, "个人词库").FontSize(24)
		ui.Row(c).Gap(10).Children(func() {
			if ui.Button(c.Key("words"), "词汇").Disabled(v.busy || v.editing || !v.abbreviations).Clicked() {
				v.abbreviations, v.page, v.previewed = false, 0, false
			}
			if ui.Button(c.Key("abbr"), "缩写").Disabled(v.busy || v.editing || v.abbreviations).Clicked() {
				v.abbreviations, v.page, v.previewed = true, 0, false
			}
		})
		if v.editing {
			v.renderEditor(c)
		} else {
			v.renderList(c)
		}
		if v.message != "" {
			ui.Text(c, v.message)
		}
		if !v.removing && len(v.conflicts) == 0 {
			v.renderPreview(c)
		}
	})
}

func (v *lexiconWindow) renderList(c *ui.Context) {
	ui.Row(c).Gap(10).Children(func() {
		if ui.TextInput(c.Key("search"), &v.search).Width(405).Placeholder("搜索正确写法或识别变体").Changed() {
			v.page = 0
		}
		label := "新增词条"
		if v.abbreviations {
			label = "新增缩写"
		}
		if ui.Button(c.Key("add"), label).Disabled(v.busy).Clicked() {
			v.edit(nil)
		}
		if ui.Button(c.Key("refresh"), "重新载入").Disabled(v.busy).Clicked() {
			v.send(lexiconRequest{Action: "reload"})
		}
		configured := 0
		for _, group := range v.groups {
			configured += len(group.Configured)
		}
		if configured > 0 && ui.Button(c.Key("migrate-config"), "导入配置规则").Disabled(v.busy).Clicked() {
			v.send(lexiconRequest{Action: "migrate_config"})
		}
	})
	search := strings.ToLower(strings.TrimSpace(v.search))
	var visible []*wordGroup
	for i := range v.groups {
		group := &v.groups[i]
		hasAbbreviation := len(group.Abbreviations) > 0
		hasWord := !hasAbbreviation || len(group.Automatic) > len(group.Abbreviations) || len(group.Candidates) > 0
		if (v.abbreviations && !hasAbbreviation) || (!v.abbreviations && !hasWord) {
			continue
		}
		searchable := group.Term + "\n" + strings.Join(group.Automatic, "\n") + "\n" + strings.Join(group.Candidates, "\n")
		if strings.Contains(strings.ToLower(searchable), search) {
			visible = append(visible, group)
		}
	}
	if len(visible) == 0 {
		ui.Text(c, "没有匹配的词条。")
		return
	}
	const pageSize = 5
	pages := (len(visible) + pageSize - 1) / pageSize
	v.page = min(v.page, pages-1)
	for _, group := range visible[v.page*pageSize : min(len(visible), (v.page+1)*pageSize)] {
		label := fmt.Sprintf("%s   ·   %d 自动 / %d 候选", shortText(group.Term, 34),
			len(group.Automatic)-len(group.Abbreviations), len(group.Candidates))
		if len(group.Configured) > 0 {
			label += fmt.Sprintf(" / %d 配置规则", len(group.Configured))
		}
		if v.abbreviations {
			label = shortText(group.Abbreviations[0]+" → "+group.Term, 55)
		}
		ui.Row(c.Key("term-" + group.Term)).Gap(12).AlignItems(ui.Center).Children(func() {
			if len(group.Configured) == 0 {
				if ui.Button(c.Key("edit-"+group.Term), "编辑").Disabled(v.busy).Clicked() {
					v.edit(group)
				}
			} else {
				ui.Text(c, "在「数据与配置」修改")
			}
			ui.Text(c, label)
		})
	}
	ui.Row(c).Gap(12).AlignItems(ui.Center).Children(func() {
		if ui.Button(c.Key("previous"), "上一页").Disabled(v.busy || v.page == 0).Clicked() {
			v.page--
		}
		ui.Text(c, fmt.Sprintf("%d / %d 页 · %d 条", v.page+1, pages, len(visible)))
		if ui.Button(c.Key("next"), "下一页").Disabled(v.busy || v.page+1 == pages).Clicked() {
			v.page++
		}
	})
}

func (v *lexiconWindow) renderEditor(c *ui.Context) {
	if len(v.conflicts) > 0 {
		for _, pair := range v.conflicts[:min(4, len(v.conflicts))] {
			ui.Text(c, shortText(fmt.Sprintf("「%s」目前属于「%s」", pair[0], pair[1]), 64))
		}
		if len(v.conflicts) > 4 {
			ui.Text(c, fmt.Sprintf("共 %d 项冲突", len(v.conflicts)))
		}
		ui.Row(c).Gap(12).Children(func() {
			if ui.Button(c.Key("keep"), "保留原词条，返回编辑").Clicked() {
				v.conflicts = nil
			}
			if v.pending.Action == "save" && ui.Button(c.Key("move"), "移到当前词条").Clicked() {
				request := v.pending
				request.Move = v.conflicts
				v.send(request)
			}
		})
		return
	}
	if v.removing {
		ui.Text(c, "确认移除「"+shortText(v.draft.Term, 36)+"」的当前词条？")
		ui.Row(c).Gap(12).Children(func() {
			if ui.Button(c.Key("confirm-remove"), "确认移除").Disabled(v.busy).Clicked() {
				request := v.draft
				request.Remove = true
				v.send(request)
			}
			if ui.Button(c.Key("keep-term"), "返回编辑").Disabled(v.busy).Clicked() {
				v.removing = false
			}
		})
		return
	}
	ui.Text(c, "正确写法")
	if v.draft.Previous == nil {
		ui.TextInput(c.Key("term"), &v.draft.Term).Width(450).Disabled(v.busy)
	} else {
		ui.Text(c, shortText(v.draft.Term, 52)).FontSize(18)
	}
	if v.abbreviations {
		ui.Text(c, "填写 MA、VE 或 MAVE。只有整组字母相符才合并。")
	} else {
		ui.Row(c).Gap(16).Children(func() {
			ui.Column(c.Key("automatic-field")).Gap(6).Children(func() {
				ui.Text(c, "自动替换 · 每行一个变体（首尾空格会保留）")
				ui.TextArea(c.Key("automatic"), &v.draft.Automatic).Width(344).Height(128).Disabled(v.busy)
			})
			ui.Column(c.Key("candidates-field")).Gap(6).Children(func() {
				ui.Text(c, "只作候选 · 每行一个变体")
				ui.TextArea(c.Key("candidates"), &v.draft.Candidates).Width(344).Height(128).Disabled(v.busy)
			})
		})
	}
	ui.Row(c).Gap(10).Children(func() {
		if ui.Button(c.Key("save"), "保存").Disabled(v.busy).Clicked() {
			v.send(v.draft)
		}
		if ui.Button(c.Key("cancel"), "返回词库").Disabled(v.busy).Clicked() {
			v.editing, v.previewed = false, false
			v.message = ""
		}
		if v.draft.Previous != nil && ui.Button(c.Key("remove"), "移除词条").Disabled(v.busy).Clicked() {
			v.removing = true
		}
	})
}

func (v *lexiconWindow) renderPreview(c *ui.Context) {
	ui.Text(c, "试句预览").FontSize(17)
	ui.Row(c).Gap(10).Children(func() {
		if ui.TextInput(c.Key("sample"), &v.sample).Width(535).Placeholder("例如：用瑞迪斯测试，M A、M A S 和 MAS").Changed() {
			v.previewed = false
		}
		if ui.Button(c.Key("preview"), "查看结果").Disabled(v.busy || strings.TrimSpace(v.sample) == "").Clicked() {
			request := lexiconRequest{}
			if v.editing {
				request = v.draft
			}
			request.Action, request.Text = "preview", v.sample
			v.send(request)
		}
	})
	if v.previewed {
		ui.Text(c, shortText(v.result, 75))
		label := "本句未命中词库规则"
		if v.matches != "" {
			label = "命中  " + shortText(v.matches, 66)
		}
		ui.Text(c, label)
	}
}

func shortText(text string, maxRunes int) string {
	characters := []rune(text)
	if len(characters) <= maxRunes {
		return text
	}
	return string(characters[:maxRunes]) + "…"
}
