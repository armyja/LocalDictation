package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"
	"strings"
	"time"

	"github.com/egoist/mygo"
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
	wrong         string
	right         string
	candidates    []string
	personalTerms []string
	notice        string
	replaceMode   string
	titlePrefix   string
	hideExpand    bool
	autoDismissMs int
	interacted    bool
	remember      bool
	expanded      bool
	busy          bool
	message       string
	rect          [4]int
	hasRect       bool
	send          func(correctionRequest)
	onLayout      func(expanded bool)
	onClose       func()
}

const (
	barGapDIP      = 8
	barMinWidth    = 360
	barMaxWidth    = 620
	barHeight      = 96
	formWidth      = 430
	formHeight     = 264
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
	return bar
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
	v.message = ""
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
		Wrong:     strings.TrimSpace(v.wrong),
		Right:     right,
		Remember:  v.remember,
		Activated: v.expanded,
	})
}

func (v *correctionBar) submitForm(remember, apply bool) {
	wrong := strings.TrimSpace(v.wrong)
	right := strings.TrimSpace(v.right)
	if wrong == "" || right == "" || wrong == right {
		v.message = "原词和正确词都要填写，且内容不能相同。"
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
	v.message = ""
	if expanded && v.right == "" && len(v.candidates) > 0 {
		v.right = v.candidates[0]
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
	if update.Error != "" {
		v.message = update.Error
	}
	if update.Action == "suggest_reply" {
		v.candidates = compactStrings(update.Candidates, 5)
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
}

func (v *correctionBar) render(c *ui.Context) {
	theme := c.Theme()
	c.OnShortcut(0, ui.KeyEscape, func() {
		v.cancel()
	})
	if v.expanded {
		c.OnShortcut(0, ui.KeyEnter, func() {
			v.submitForm(true, v.replaceMode == "native")
		})
	}

	surface := theme.Background
	ui.Column(c).Fill().Padding(10, 12).Gap(8).Background(surface).Border(1, theme.Border).Radius(10).Children(func() {
		if !v.expanded {
			v.renderCompactBar(c, theme)
		} else {
			v.renderExpandedForm(c, theme)
		}
	})
}

func (v *correctionBar) shouldAutoDismiss() bool {
	return v.autoDismissMs > 0 && !v.interacted && !v.expanded && !v.busy
}

func (v *correctionBar) renderCompactBar(c *ui.Context, theme *ui.Theme) {
	ui.Row(c).Gap(8).AlignItems(ui.Center).Children(func() {
		label := "「" + shortText(v.wrong, 16) + "」"
		if v.titlePrefix != "" {
			label = v.titlePrefix + " " + label
		}
		ui.Text(c, label).FontSize(13).TextColor(theme.TextMuted).DragWindow()
		modeText := "直接替换"
		if v.replaceMode == "none" {
			modeText = "仅记词库"
		}
		ui.Badge(c, modeText)
		ui.Spacer(c)
		if ui.Checkbox(c, &v.remember, "记住").Disabled(v.busy).Changed() {
			v.interacted = true
		}
		if !v.hideExpand && ui.Button(c.Key("expand"), "手动改").Disabled(v.busy).Clicked() {
			v.setExpanded(true)
		}
		if ui.Button(c.Key("close"), "×").Clicked() {
			v.cancel()
		}
	})

	ui.Row(c).Gap(6).Wrap().Children(func() {
		for i, cand := range v.candidates {
			label := fmt.Sprintf("%d %s", i+1, shortText(cand, 18))
			if i == 0 {
				if ui.PrimaryButton(c.Key(fmt.Sprintf("cand-%d", i)), label).Disabled(v.busy).Clicked() {
					v.applyCandidate(i)
				}
			} else {
				if ui.Button(c.Key(fmt.Sprintf("cand-%d", i)), label).Disabled(v.busy).Clicked() {
					v.applyCandidate(i)
				}
			}
		}
	})

	if v.message != "" {
		ui.Text(c, shortText(v.message, 60)).FontSize(12).TextColor(theme.Danger)
	}
}

func (v *correctionBar) renderExpandedForm(c *ui.Context, theme *ui.Theme) {
	ui.Row(c).Gap(8).AlignItems(ui.Center).Children(func() {
		ui.Text(c, "添加纠错").FontSize(16).Bold().DragWindow()
		ui.Spacer(c)
		if len(v.candidates) > 0 && ui.Button(c.Key("collapse"), "候选条").Disabled(v.busy).Clicked() {
			v.setExpanded(false)
		}
		if ui.Button(c.Key("close-form"), "关闭").Clicked() {
			v.cancel()
		}
	})

	ui.Row(c).Gap(8).AlignItems(ui.Center).Children(func() {
		ui.Text(c, "原词").Width(52).TextColor(theme.TextMuted)
		if ui.TextInput(c.Key("wrong"), &v.wrong).FillWidth().Placeholder("输入识别错的词").Disabled(v.busy).OnChange(func() {
			trimmed := strings.TrimSpace(v.wrong)
			if trimmed != "" && v.send != nil {
				v.send(correctionRequest{Action: "suggest", Wrong: trimmed})
			}
		}).Changed() {
			v.message = ""
		}
	})

	ui.Row(c).Gap(8).AlignItems(ui.Center).Children(func() {
		ui.Text(c, "正确词").Width(52).TextColor(theme.TextMuted)
		ui.Autocomplete(c.Key("right"), &v.right, v.suggestions()).FillWidth().Placeholder("选择或输入正确写法").Disabled(v.busy)
	})

	feedback := v.message
	feedbackColor := theme.Danger
	if feedback == "" {
		feedback = v.notice
		feedbackColor = theme.TextMuted
	}
	if feedback == "" && strings.TrimSpace(v.wrong) == "" {
		feedback = "没有读到选区，可手动填写原词。"
	} else if feedback == "" && v.replaceMode == "sendinput" {
		feedback = "手动编辑会切走原窗口焦点，仅可记住供以后使用。"
	}
	if feedback != "" {
		ui.Text(c, shortText(feedback, 64)).FontSize(12).TextColor(feedbackColor)
	}

	ui.Spacer(c)
	ui.Row(c).Gap(8).Children(func() {
		if v.replaceMode == "native" {
			if ui.Button(c.Key("apply-once"), "仅改这次").Disabled(v.busy).Clicked() {
				v.submitForm(false, true)
			}
			if ui.PrimaryButton(c.Key("apply-remember"), "改这次并记住").Disabled(v.busy).Clicked() {
				v.submitForm(true, true)
			}
		} else {
			if ui.PrimaryButton(c.Key("remember-only"), "记住供以后使用").Disabled(v.busy).Clicked() {
				v.submitForm(true, false)
			}
		}
		ui.Spacer(c)
		if ui.Button(c.Key("cancel"), "取消").Clicked() {
			v.cancel()
		}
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
