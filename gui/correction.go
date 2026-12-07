package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"
	"strings"
	"time"

	"github.com/egoist/mygo"
	s "github.com/egoist/mygo/style"
	"github.com/egoist/mygo/ui"
)

type correctionRequest struct {
	Action    string `json:"action"`
	Wrong     string `json:"wrong,omitempty"`
	Right     string `json:"right,omitempty"`
	Remember  bool   `json:"remember,omitempty"`
	Activated bool   `json:"activated,omitempty"`
}

type correctionUpdate struct {
	Action        string   `json:"action"`
	Wrong         string   `json:"wrong"`
	Right         string   `json:"right"`
	Candidates    []string `json:"candidates"`
	PersonalTerms []string `json:"personal_terms"`
	Notice        string   `json:"notice"`
	ReplaceMode   string   `json:"replace_mode"`
	TitlePrefix   string   `json:"title_prefix"`
	HideExpand    bool     `json:"hide_expand"`
	AutoDismissMs int      `json:"auto_dismiss_ms"`
	Rect          [4]int   `json:"rect"`
	HasRect       bool     `json:"has_rect"`
	Digit         int      `json:"digit"`
	Error         string   `json:"error"`
	Close         bool     `json:"close"`
}

type correctionBar struct {
	wrong            string
	right            string
	candidates       []string
	personalTerms    []string
	notice           string
	replaceMode      string
	titlePrefix      string
	hideExpand       bool
	autoDismissMs    int
	interacted       bool
	remember         bool
	expanded         bool
	busy             bool
	message          string
	rect             [4]int
	hasRect          bool
	send             func(correctionRequest)
	onLayout         func(expanded bool)
	onClose          func()
	wrongState       *ui.Signal[string]
	rightState       *ui.Signal[string]
	rememberState    *ui.Signal[bool]
	expandedState    *ui.Signal[bool]
	busyState        *ui.Signal[bool]
	candidateRev     *ui.Signal[uint64]
	messageRev       *ui.Signal[uint64]
	suggestionsState *ui.Signal[[]string]
}

const (
	barGapDIP   = 8
	barMinWidth = 360
	barMaxWidth = 620
	barHeight   = 96
	formWidth   = 430
	formHeight  = 264
)

func newCorrectionBar(initial correctionUpdate, send func(correctionRequest)) *correctionBar {
	mode := initial.ReplaceMode
	if mode == "" {
		mode = "none"
	}
	bar := &correctionBar{
		wrong:         initial.Wrong,
		right:         initial.Right,
		candidates:    compactStrings(initial.Candidates, 5),
		personalTerms: compactStrings(initial.PersonalTerms, 200),
		notice:        initial.Notice,
		replaceMode:   mode,
		titlePrefix:   initial.TitlePrefix,
		hideExpand:    initial.HideExpand,
		autoDismissMs: initial.AutoDismissMs,
		rect:          initial.Rect,
		hasRect:       initial.HasRect,
		send:          send,
	}
	bar.expanded = strings.TrimSpace(bar.wrong) == "" || len(bar.candidates) == 0
	if bar.right == "" && len(bar.candidates) > 0 && bar.expanded {
		bar.right = bar.candidates[0]
	}
	bar.wrongState = ui.NewSignal(bar.wrong)
	bar.rightState = ui.NewSignal(bar.right)
	bar.rememberState = ui.NewSignal(false)
	bar.expandedState = ui.NewSignal(bar.expanded)
	bar.busyState = ui.NewSignal(false)
	bar.candidateRev = ui.NewSignal(uint64(0))
	bar.messageRev = ui.NewSignal(uint64(0))
	bar.suggestionsState = ui.NewSignalFunc(bar.suggestions(), nil)
	return bar
}

func (v *correctionBar) refreshCandidates() {
	v.suggestionsState.Set(v.suggestions())
	v.candidateRev.Set(v.candidateRev.Peek() + 1)
}

func (v *correctionBar) refreshMessage() {
	v.messageRev.Set(v.messageRev.Peek() + 1)
}

func compactStrings(items []string, limit int) []string {
	out := make([]string, 0, min(len(items), limit))
	seen := make(map[string]struct{}, len(items))
	for _, item := range items {
		trimmed := strings.TrimSpace(item)
		if trimmed == "" {
			continue
		}
		if _, exists := seen[trimmed]; exists {
			continue
		}
		seen[trimmed] = struct{}{}
		out = append(out, trimmed)
		if len(out) >= limit {
			break
		}
	}
	return out
}

func (v *correctionBar) desiredSize() (int, int) {
	if v.expanded {
		return formWidth, formHeight
	}
	chipsWidth := 24
	for _, cand := range v.candidates {
		textPx := 0
		for _, r := range shortText(cand, 18) {
			if r < 128 {
				textPx += 8
			} else {
				textPx += 13
			}
		}
		chipsWidth += textPx + 42
	}
	width := min(max(max(chipsWidth, 340), barMinWidth), barMaxWidth)
	rows := 1
	if chipsWidth > barMaxWidth {
		rows = 2
	}
	height := barHeight + (rows-1)*38
	if v.message != "" {
		width = max(width, 420)
		height += 24
	}
	return width, height
}

func (v *correctionBar) suggestions() []string {
	combined := make([]string, 0, len(v.candidates)+len(v.personalTerms))
	seen := make(map[string]struct{}, len(v.candidates)+len(v.personalTerms))
	for _, item := range v.candidates {
		if _, ok := seen[item]; !ok {
			seen[item] = struct{}{}
			combined = append(combined, item)
		}
	}
	for _, item := range v.personalTerms {
		if _, ok := seen[item]; !ok {
			seen[item] = struct{}{}
			combined = append(combined, item)
		}
	}
	return combined
}

func (v *correctionBar) emit(req correctionRequest) {
	if v.busy {
		return
	}
	v.busy = true
	v.busyState.Set(true)
	v.message = ""
	v.refreshMessage()
	if v.send != nil {
		v.send(req)
	}
}

func (v *correctionBar) applyCandidate(index int) {
	if index < 0 || index >= len(v.candidates) {
		return
	}
	v.interacted = true
	right := v.candidates[index]
	if v.replaceMode == "none" {
		v.emit(correctionRequest{
			Action:    "remember_only",
			Wrong:     strings.TrimSpace(v.wrong),
			Right:     right,
			Remember:  true,
			Activated: v.expanded,
		})
		return
	}
	v.emit(correctionRequest{
		Action:    "apply",
		Wrong:     strings.TrimSpace(v.wrongState.Peek()),
		Right:     right,
		Remember:  v.rememberState.Peek(),
		Activated: v.expanded,
	})
}

func (v *correctionBar) submitForm(remember, apply bool) {
	wrong := strings.TrimSpace(v.wrongState.Peek())
	right := strings.TrimSpace(v.rightState.Peek())
	if wrong == "" || right == "" || wrong == right {
		v.message = "原词和正确词都要填写，且内容不能相同。"
		v.refreshMessage()
		return
	}
	if apply {
		v.emit(correctionRequest{
			Action:    "apply",
			Wrong:     wrong,
			Right:     right,
			Remember:  remember,
			Activated: v.expanded,
		})
		return
	}
	v.emit(correctionRequest{
		Action:    "remember_only",
		Wrong:     wrong,
		Right:     right,
		Remember:  true,
		Activated: v.expanded,
	})
}

func (v *correctionBar) cancel() {
	if v.send != nil {
		v.send(correctionRequest{Action: "cancel"})
	}
	if v.onClose != nil {
		v.onClose()
	}
}

func (v *correctionBar) setExpanded(expanded bool) {
	if v.expanded == expanded {
		return
	}
	v.interacted = true
	v.expanded = expanded
	v.expandedState.Set(expanded)
	v.message = ""
	v.refreshMessage()
	if expanded && v.right == "" && len(v.candidates) > 0 {
		v.right = v.candidates[0]
		v.rightState.Set(v.right)
	}
	if expanded && v.send != nil {
		v.send(correctionRequest{Action: "expand"})
	}
	if v.onLayout != nil {
		v.onLayout(expanded)
	}
}

func (v *correctionBar) receive(update correctionUpdate) {
	v.busy = false
	v.busyState.Set(false)
	if update.Error != "" {
		v.message = update.Error
	}
	if update.Action == "suggest_reply" {
		v.candidates = compactStrings(update.Candidates, 5)
		v.refreshCandidates()
		v.refreshMessage()
		return
	}
	if update.Action == "select_digit" && !v.expanded {
		v.applyCandidate(update.Digit - 1)
		return
	}
	if update.Action == "close" || update.Close {
		if v.onClose != nil {
			v.onClose()
		}
	}
	v.refreshMessage()
}

func (v *correctionBar) render() {
	c := ui.Current()
	theme := c.Theme()
	surface := s.Palette.Background
	ui.Column().Style(s.Width(s.Fill), s.Height(s.Fill), s.Padding(10, 12), s.Gap(8), s.Background(surface), s.BorderWidth(1), s.BorderColor(s.Palette.Border), s.Radius(10)).Children(func() {
		ui.Shortcut(0, ui.KeyEscape, func() { v.cancel() })
		ui.Shortcut(0, ui.KeyEnter, func() {
			if v.expanded {
				v.submitForm(true, v.replaceMode == "native")
			}
		})
		ui.DynamicOn(v.expandedState.Get, func(expanded bool) {
			if expanded {
				v.renderExpandedForm(theme)
			} else {
				v.renderCompactBar(theme)
			}
		})
	})
}

func (v *correctionBar) shouldAutoDismiss() bool {
	return v.autoDismissMs > 0 && !v.interacted && !v.expanded && !v.busy
}

func (v *correctionBar) renderCompactBar(theme *ui.Theme) {
	ui.Row().Style(s.Gap(8), s.Align(s.Center)).Children(func() {
		label := "「" + shortText(v.wrong, 16) + "」"
		if v.titlePrefix != "" {
			label = v.titlePrefix + " " + label
		}
		ui.Text(label).Style(s.FontSize(13), s.TextColor(theme.TextMuted)).DragWindow()
		modeText := "直接替换"
		if v.replaceMode == "none" {
			modeText = "仅记词库"
		}
		ui.Badge(modeText)
		ui.Spacer()
		ui.Checkbox(v.rememberState, "记住").Disabled(v.busyState).OnChange(func() {
			v.remember = v.rememberState.Peek()
			v.interacted = true
		})
		if !v.hideExpand {
			ui.Button("手动改").Key("expand").Disabled(v.busyState).OnClick(func() {
				v.setExpanded(true)
			})
		}
		ui.Button("×").Key("close").OnClick(func() {
			v.cancel()
		})
	})

	ui.Row().Style(s.Gap(6), s.Wrap(true)).Children(func() {
		ui.Dynamic(func() {
			v.candidateRev.Get()
			for i, cand := range v.candidates {
				label := fmt.Sprintf("%d %s", i+1, shortText(cand, 18))
				if i == 0 {
					ui.PrimaryButton(label).Key(fmt.Sprintf("cand-%d", i)).Disabled(v.busyState).OnClick(func() {
						v.applyCandidate(i)
					})
				} else {
					ui.Button(label).Key(fmt.Sprintf("cand-%d", i)).Disabled(v.busyState).OnClick(func() {
						v.applyCandidate(i)
					})
				}
			}
		})
	})

	ui.Dynamic(func() {
		v.messageRev.Get()
		if v.message != "" {
			ui.Text(shortText(v.message, 60)).Style(s.FontSize(12), s.TextColor(theme.Danger))
		}
	})
}

func (v *correctionBar) renderExpandedForm(theme *ui.Theme) {
	ui.Row().Style(s.Gap(8), s.Align(s.Center)).Children(func() {
		ui.Text("添加纠错").Style(s.FontSize(16), s.FontWeight(s.Bold)).DragWindow()
		ui.Spacer()
		if len(v.candidates) > 0 {
			ui.Button("候选条").Key("collapse").Disabled(v.busyState).OnClick(func() {
				v.setExpanded(false)
			})
		}
		ui.Button("关闭").Key("close-form").OnClick(func() {
			v.cancel()
		})
	})

	ui.Row().Style(s.Gap(8), s.Align(s.Center)).Children(func() {
		ui.Text("原词").Style(s.Width(52), s.TextColor(theme.TextMuted))
		ui.TextInput(v.wrongState).Placeholder("输入识别错的词").Key("wrong").Style(s.Width(s.Fill)).Disabled(v.busyState).OnChange(func() {
			v.wrong = v.wrongState.Peek()
			v.message = ""
			v.refreshMessage()
			trimmed := strings.TrimSpace(v.wrong)
			if trimmed != "" && v.send != nil {
				v.send(correctionRequest{Action: "suggest", Wrong: trimmed})
			}
		})
	})

	ui.Row().Style(s.Gap(8), s.Align(s.Center)).Children(func() {
		ui.Text("正确词").Style(s.Width(52), s.TextColor(theme.TextMuted))
		ui.Autocomplete(v.rightState, v.suggestionsState).Placeholder("选择或输入正确写法").Key("right").Style(s.Width(s.Fill)).Disabled(v.busyState).OnChange(func() {
			v.right = v.rightState.Peek()
		})
	})

	ui.Dynamic(func() {
		v.messageRev.Get()
		v.wrongState.Get()
		feedback := v.message
		feedbackColor := theme.Danger
		if feedback == "" {
			feedback = v.notice
			feedbackColor = theme.TextMuted
		}
		if feedback == "" && strings.TrimSpace(v.wrongState.Peek()) == "" {
			feedback = "没有读到选区，可手动填写原词。"
		} else if feedback == "" && v.replaceMode == "sendinput" {
			feedback = "手动编辑会切走原窗口焦点，仅可记住供以后使用。"
		}
		if feedback != "" {
			ui.Text(shortText(feedback, 64)).Style(s.FontSize(12), s.TextColor(feedbackColor))
		}
	})

	ui.Spacer()
	ui.Row().Style(s.Gap(8)).Children(func() {
		if v.replaceMode == "native" {
			ui.Button("仅改这次").Key("apply-once").Disabled(v.busyState).OnClick(func() {
				v.submitForm(false, true)
			})
			ui.PrimaryButton("改这次并记住").Key("apply-remember").Disabled(v.busyState).OnClick(func() {
				v.submitForm(true, true)
			})
		} else {
			ui.PrimaryButton("记住供以后使用").Key("remember-only").Disabled(v.busyState).OnClick(func() {
				v.submitForm(true, false)
			})
		}
		ui.Spacer()
		ui.Button("取消").Key("cancel").OnClick(func() {
			v.cancel()
		})
	})
}

func clampBarRect(anchor, workArea mygo.Rectangle, width, height int) (int, int) {
	x := anchor.X
	y := anchor.Y + anchor.Height + barGapDIP
	if anchor.Height == 0 {
		y = anchor.Y + barGapDIP + 12
	}
	if y+height > workArea.Y+workArea.Height {
		above := anchor.Y - height - barGapDIP
		if above >= workArea.Y {
			y = above
		} else {
			y = max(workArea.Y, workArea.Y+workArea.Height-height)
		}
	}
	if x+width > workArea.X+workArea.Width {
		x = workArea.X + workArea.Width - width
	}
	if x < workArea.X {
		x = workArea.X
	}
	if y < workArea.Y {
		y = workArea.Y
	}
	return x, y
}

func placeCorrectionWindow(raw [4]int, hasRect bool, width, height int) (int, int) {
	var anchor mygo.Rectangle
	var display mygo.Display
	if !hasRect {
		pt := mygo.Screen.CursorScreenPoint()
		display = mygo.Screen.DisplayNearestPoint(pt)
		anchor = mygo.Rectangle{X: pt.X, Y: pt.Y, Width: 1, Height: 16}
	} else {
		displays := mygo.Screen.Displays()
		display = mygo.Screen.PrimaryDisplay()
		best := false
		for _, candidate := range displays {
			scale := candidate.ScaleFactor
			if scale <= 0 {
				scale = 1
			}
			dx := int(float64(raw[0]) / scale)
			dy := int(float64(raw[1]) / scale)
			b := candidate.Bounds
			if dx >= b.X && dx < b.X+b.Width && dy >= b.Y && dy < b.Y+b.Height {
				display = candidate
				best = true
				break
			}
		}
		if !best && display.ScaleFactor <= 0 {
			display.ScaleFactor = 1
		}
		scale := display.ScaleFactor
		if scale <= 0 {
			scale = 1
		}
		anchor = mygo.Rectangle{
			X:      int(float64(raw[0]) / scale),
			Y:      int(float64(raw[1]) / scale),
			Width:  max(1, int(float64(raw[2])/scale)),
			Height: max(1, int(float64(raw[3])/scale)),
		}
	}
	return clampBarRect(anchor, display.WorkArea, width, height)
}

func runCorrection() error {
	scanner := bufio.NewScanner(os.Stdin)
	scanner.Buffer(make([]byte, 4096), 1<<20)
	if !scanner.Scan() {
		return fmt.Errorf("correction state is missing")
	}
	var initial correctionUpdate
	if err := json.Unmarshal(scanner.Bytes(), &initial); err != nil {
		return err
	}

	encoder := json.NewEncoder(os.Stdout)
	bar := newCorrectionBar(initial, func(req correctionRequest) {
		_ = encoder.Encode(req)
	})

	mygo.App.WhenReady(func() {
		width, height := bar.desiredSize()
		x, y := placeCorrectionWindow(bar.rect, bar.hasRect, width, height)
		window := mygo.NewWindow(mygo.WindowOptions{
			Title:         "LocalDictation · 纠错候选",
			X:             x,
			Y:             y,
			Width:         width,
			Height:        height,
			Frameless:     true,
			Panel:         true,
			AlwaysOnTop:   true,
			SkipTaskbar:   true,
			DisableResize: true,
			CornerRadius:  10,
			Hidden:        true,
			Content:       ui.View(bar.render),
		})
		hwnd := window.NativeHandle()
		bar.onClose = func() {
			mygo.App.Quit()
		}
		bar.onLayout = func(expanded bool) {
			w, h := bar.desiredSize()
			nx, ny := placeCorrectionWindow(bar.rect, bar.hasRect, w, h)
			window.SetBounds(mygo.Rectangle{X: nx, Y: ny, Width: w, Height: h})
			configureCorrectionWindow(hwnd, expanded)
			if expanded {
				window.Focus()
			}
		}
		configureCorrectionWindow(hwnd, bar.expanded)
		if bar.expanded {
			window.Show()
			window.Focus()
		} else {
			window.ShowInactive()
		}
		if bar.autoDismissMs > 0 {
			delay := time.Duration(bar.autoDismissMs) * time.Millisecond
			time.AfterFunc(delay, func() {
				window.Update(func() {
					if bar.shouldAutoDismiss() {
						bar.cancel()
					}
				})
			})
		}

		go func() {
			for scanner.Scan() {
				var update correctionUpdate
				if err := json.Unmarshal(scanner.Bytes(), &update); err != nil {
					continue
				}
				window.Update(func() {
					bar.receive(update)
				})
			}
			window.Update(func() { mygo.App.Quit() })
		}()
	})
	return mygo.App.Run()
}
