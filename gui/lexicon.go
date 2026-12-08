package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"
	"strings"

	"github.com/egoist/mygo"
	s "github.com/egoist/mygo/style"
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
	groups          []wordGroup
	abbreviations   bool
	editing         bool
	removing        bool
	page            int
	draft           lexiconRequest
	pending         lexiconRequest
	busy            bool
	conflicts       [][2]string
	message         string
	searchSignal    *ui.Signal[string]
	termSignal      *ui.Signal[string]
	automatic       *ui.Signal[string]
	candidates      *ui.Signal[string]
	sampleSignal    *ui.Signal[string]
	revision        *ui.Signal[uint64]
	listRevision    *ui.Signal[uint64]
	lastSearch      string
	result          string
	matches         string
	previewed       bool
	previewedSample string
	sendRequest     func(lexiconRequest)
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
	view.ensureSignals()
	mygo.App.WhenReady(func() {
		window := mygo.NewWindow(mygo.WindowOptions{
			Title: "LocalDictation · 个人词库",
			Width: 790, Height: 650, MinWidth: 790, MinHeight: 650,
			Content: ui.View(func() {
				ui.Dynamic(func() {
					view.revision.Get()
					view.render()
				})
			}),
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
		v.refresh()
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
	v.refresh()
}

func (v *lexiconWindow) ensureSignals() {
	if v.searchSignal != nil {
		return
	}
	v.searchSignal = ui.NewSignal("")
	v.termSignal = ui.NewSignal("")
	v.automatic = ui.NewSignal("")
	v.candidates = ui.NewSignal("")
	v.sampleSignal = ui.NewSignal("")
	v.revision = ui.NewSignal(uint64(0))
	v.listRevision = ui.NewSignal(uint64(0))
}

func (v *lexiconWindow) refresh() {
	v.ensureSignals()
	v.revision.Set(v.revision.Peek() + 1)
}

func (v *lexiconWindow) refreshList() {
	v.ensureSignals()
	v.listRevision.Set(v.listRevision.Peek() + 1)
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
		v.previewedSample = v.sampleSignal.Peek()
	}
	v.refresh()
}

func (v *lexiconWindow) edit(group *wordGroup) {
	v.editing, v.removing, v.previewed = true, false, false
	v.message, v.conflicts = "", nil
	v.draft = lexiconRequest{Action: "save", Previous: group, Abbreviation: v.abbreviations}
	v.termSignal.Set("")
	v.automatic.Set("")
	v.candidates.Set("")
	if group != nil {
		v.termSignal.Set(group.Term)
		var aliases []string
		for _, alias := range group.Automatic {
			if !contains(group.Abbreviations, alias) {
				aliases = append(aliases, alias)
			}
		}
		v.automatic.Set(strings.Join(aliases, "\n"))
		v.candidates.Set(strings.Join(group.Candidates, "\n"))
	}
	v.refresh()
}

func (v *lexiconWindow) draftRequest() lexiconRequest {
	request := v.draft
	request.Term = v.termSignal.Peek()
	request.Automatic = v.automatic.Peek()
	request.Candidates = v.candidates.Peek()
	return request
}

func contains(items []string, target string) bool {
	for _, item := range items {
		if item == target {
			return true
		}
	}
	return false
}

func (v *lexiconWindow) render() {
	ui.Column().Style(s.Padding(24), s.Gap(12)).Children(func() {
		ui.Text("个人词库").Style(s.FontSize(24))
		ui.Row().Style(s.Gap(10)).Children(func() {
			ui.Button("词汇").Key("words").Disabled(v.busy || v.editing || !v.abbreviations).OnClick(func() {
				v.abbreviations, v.page, v.previewed = false, 0, false
				v.refresh()
			})
			ui.Button("缩写").Key("abbr").Disabled(v.busy || v.editing || v.abbreviations).OnClick(func() {
				v.abbreviations, v.page, v.previewed = true, 0, false
				v.refresh()
			})
		})
		if v.editing {
			v.renderEditor()
		} else {
			v.renderList()
		}
		if v.message != "" {
			ui.Text(v.message)
		}
		if !v.removing && len(v.conflicts) == 0 {
			v.renderPreview()
		}
	})
}

func (v *lexiconWindow) renderList() {
	ui.Row().Style(s.Gap(10)).Children(func() {
		ui.TextInput(v.searchSignal).Placeholder("搜索正确写法或识别变体").Key("search").Style(s.Width(405))
		label := "新增词条"
		if v.abbreviations {
			label = "新增缩写"
		}
		ui.Button(label).Key("add").Disabled(v.busy).OnClick(func() {
			v.edit(nil)
		})
		ui.Button("重新载入").Key("refresh").Disabled(v.busy).OnClick(func() {
			v.send(lexiconRequest{Action: "reload"})
		})
		configured := 0
		for _, group := range v.groups {
			configured += len(group.Configured)
		}
		if configured > 0 {
			ui.Button("导入配置规则").Key("migrate-config").Disabled(v.busy).OnClick(func() {
				v.send(lexiconRequest{Action: "migrate_config"})
			})
		}
	})
	ui.Dynamic(func() {
		v.listRevision.Get()
		search := strings.ToLower(strings.TrimSpace(v.searchSignal.Get()))
		if search != v.lastSearch {
			v.page = 0
			v.lastSearch = search
		}
		v.renderVisibleGroups(search)
	})
}

func (v *lexiconWindow) renderVisibleGroups(search string) {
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
		ui.Text("没有匹配的词条。")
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
		ui.Row().Key("term-"+group.Term).Style(s.Gap(12), s.Align(s.Center)).Children(func() {
			if len(group.Configured) == 0 {
				ui.Button("编辑").Key("edit-" + group.Term).Disabled(v.busy).OnClick(func() {
					v.edit(group)
				})
			} else {
				ui.Text("在「数据与配置」修改")
			}
			ui.Text(label)
		})
	}
	ui.Row().Style(s.Gap(12), s.Align(s.Center)).Children(func() {
		ui.Button("上一页").Key("previous").Disabled(v.busy || v.page == 0).OnClick(func() {
			v.page--
			v.refreshList()
		})
		ui.Textf("%d / %d 页 · %d 条", v.page+1, pages, len(visible))
		ui.Button("下一页").Key("next").Disabled(v.busy || v.page+1 == pages).OnClick(func() {
			v.page++
			v.refreshList()
		})
	})
}

func (v *lexiconWindow) renderEditor() {
	title := "新增词条"
	if v.draft.Previous != nil {
		title = "编辑词条"
	}
	if v.abbreviations {
		title = strings.Replace(title, "词条", "缩写", 1)
	}
	if term := strings.TrimSpace(v.termSignal.Peek()); term != "" {
		title += " · " + shortText(term, 36)
	}
	ui.Text(title).Style(s.FontSize(22))
	if len(v.conflicts) > 0 {
		for _, pair := range v.conflicts[:min(4, len(v.conflicts))] {
			ui.Text(shortText(fmt.Sprintf("「%s」目前属于「%s」", pair[0], pair[1]), 64))
		}
		if len(v.conflicts) > 4 {
			ui.Textf("共 %d 项冲突", len(v.conflicts))
		}
		ui.Row().Style(s.Gap(12)).Children(func() {
			ui.Button("保留原词条，返回编辑").Key("keep").OnClick(func() {
				v.conflicts = nil
				v.refresh()
			})
			if v.pending.Action == "save" {
				ui.Button("移到当前词条").Key("move").OnClick(func() {
					request := v.pending
					request.Move = v.conflicts
					v.send(request)
				})
			}
		})
		return
	}
	if v.removing {
		ui.Text("确认移除「" + shortText(v.termSignal.Peek(), 36) + "」的当前词条？")
		ui.Row().Style(s.Gap(12)).Children(func() {
			ui.Button("确认移除").Key("confirm-remove").Disabled(v.busy).OnClick(func() {
				request := v.draftRequest()
				request.Remove = true
				v.send(request)
			})
			ui.Button("返回编辑").Key("keep-term").Disabled(v.busy).OnClick(func() {
				v.removing = false
				v.refresh()
			})
		})
		return
	}
	ui.Text("正确写法")
	if v.draft.Previous == nil {
		ui.TextInput(v.termSignal).Key("term").Style(s.Width(450)).Disabled(v.busy)
	} else {
		ui.Text(shortText(v.termSignal.Peek(), 52)).Style(s.FontSize(18))
	}
	if v.abbreviations {
		ui.Text("填写 MA、VE 或 MAVE。只有整组字母相符才合并。")
	} else {
		ui.Row().Style(s.Gap(16)).Children(func() {
			ui.Column().Key("automatic-field").Style(s.Gap(6)).Children(func() {
				ui.Text("自动替换 · 每行一个变体（首尾空格会保留）")
				ui.TextArea(v.automatic).Key("automatic").Style(s.Width(344), s.Height(128)).Disabled(v.busy)
			})
			ui.Column().Key("candidates-field").Style(s.Gap(6)).Children(func() {
				ui.Text("只作候选 · 每行一个变体")
				ui.TextArea(v.candidates).Key("candidates").Style(s.Width(344), s.Height(128)).Disabled(v.busy)
			})
		})
	}
	ui.Row().Style(s.Gap(10)).Children(func() {
		ui.Button("保存").Key("save").Disabled(v.busy).OnClick(func() {
			v.send(v.draftRequest())
		})
		ui.Button("返回词库").Key("cancel").Disabled(v.busy).OnClick(func() {
			v.editing, v.previewed = false, false
			v.message = ""
			v.refresh()
		})
		if v.draft.Previous != nil {
			ui.Button("移除词条").Key("remove").Disabled(v.busy).OnClick(func() {
				v.removing = true
				v.refresh()
			})
		}
	})
}

func (v *lexiconWindow) renderPreview() {
	ui.Text("试句预览").Style(s.FontSize(17))
	ui.Row().Style(s.Gap(10)).Children(func() {
		ui.TextInput(v.sampleSignal).Placeholder("例如：用瑞迪斯测试，M A、M A S 和 MAS").Key("sample").Style(s.Width(535))
		ui.Button("查看结果").Key("preview").Disabled(v.busy).OnClick(func() {
			if strings.TrimSpace(v.sampleSignal.Peek()) == "" {
				return
			}
			request := lexiconRequest{}
			if v.editing {
				request = v.draftRequest()
			}
			request.Action, request.Text = "preview", v.sampleSignal.Peek()
			v.send(request)
		})
	})
	ui.Dynamic(func() {
		sample := v.sampleSignal.Get()
		if v.previewed && sample == v.previewedSample {
			ui.Text(shortText(v.result, 75))
			label := "本句未命中词库规则"
			if v.matches != "" {
				label = "命中  " + shortText(v.matches, 66)
			}
			ui.Text(label)
		}
	})
}

func shortText(text string, maxRunes int) string {
	characters := []rune(text)
	if len(characters) <= maxRunes {
		return text
	}
	return string(characters[:maxRunes]) + "…"
}
