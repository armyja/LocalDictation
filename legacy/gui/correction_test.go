package main

import (
	"image/png"
	"os"
	"path/filepath"
	"testing"

	"github.com/egoist/mygo"
	"github.com/egoist/mygo/ui"
)

func TestCompactBarAppliesCandidateWithAndWithoutRemember(t *testing.T) {
	var sent []correctionRequest
	closed := false
	bar := newCorrectionBar(correctionUpdate{
		Wrong:       "瑞迪斯",
		Candidates:  []string{"Redis", "瑞地斯"},
		ReplaceMode: "sendinput",
	}, func(req correctionRequest) {
		sent = append(sent, req)
	})
	bar.onClose = func() { closed = true }

	if bar.expanded {
		t.Fatalf("expected compact bar when wrong text and candidates are present")
	}

	w, h := bar.desiredSize()
	tester := ui.NewTester(bar.render, float32(w), float32(h))
	if !tester.HasText("1 Redis") || !tester.HasText("2 瑞地斯") {
		t.Fatalf("expected candidate buttons in bar, got texts %v", tester.Texts())
	}
	if !tester.HasText("直接替换") {
		t.Fatalf("expected direct replacement badge, got texts %v", tester.Texts())
	}

	// Default remember is false: clicking candidate 1 does "apply" with remember=false.
	if err := tester.Click("1 Redis"); err != nil {
		t.Fatalf("click candidate 1: %v", err)
	}
	if len(sent) != 1 || sent[0].Action != "apply" || sent[0].Right != "Redis" || sent[0].Remember || sent[0].Activated {
		t.Fatalf("unexpected request on first apply: %+v", sent)
	}

	// Reset busy state as backend would on error/retry, toggle remember checkbox, and click candidate 2.
	bar.receive(correctionUpdate{})
	tester.Frame()
	if err := tester.Click("记住"); err != nil {
		t.Fatalf("toggle remember: %v", err)
	}
	if err := tester.Click("2 瑞地斯"); err != nil {
		t.Fatalf("click candidate 2: %v", err)
	}
	if len(sent) != 2 || sent[1].Action != "apply" || sent[1].Right != "瑞地斯" || !sent[1].Remember {
		t.Fatalf("unexpected request with remember=true: %+v", sent)
	}

	// Server reply closes the bar.
	bar.receive(correctionUpdate{Action: "apply_result", Close: true})
	if !closed {
		t.Fatalf("expected bar to close on Close=true")
	}
}

func TestCompactBarExpandsToManualFormAndCollapsesBack(t *testing.T) {
	var sent []correctionRequest
	bar := newCorrectionBar(correctionUpdate{
		Wrong:         "瑞迪斯",
		Candidates:    []string{"Redis"},
		PersonalTerms: []string{"Nginx", "CyIME"},
		ReplaceMode:   "native",
	}, func(req correctionRequest) {
		sent = append(sent, req)
	})

	w, h := bar.desiredSize()
	tester := ui.NewTester(bar.render, float32(w), float32(h))
	if err := tester.Click("手动改"); err != nil {
		t.Fatalf("click expand: %v", err)
	}
	if !bar.expanded {
		t.Fatalf("expected expanded manual form")
	}
	if len(sent) != 1 || sent[0].Action != "expand" {
		t.Fatalf("expected expand notification, got %+v", sent)
	}

	fw, fh := bar.desiredSize()
	tester.Resize(float32(fw), float32(fh))
	tester.Frame()
	if !tester.HasText("改这次并记住") || !tester.HasText("仅改这次") {
		t.Fatalf("expected native apply buttons in expanded form, got %v", tester.Texts())
	}

	if err := tester.Click("改这次并记住"); err != nil {
		t.Fatalf("click apply-remember: %v", err)
	}
	if len(sent) != 2 || sent[1].Action != "apply" || sent[1].Right != "Redis" || !sent[1].Remember || !sent[1].Activated {
		t.Fatalf("unexpected manual submit: %+v", sent)
	}

	bar.receive(correctionUpdate{})
	tester.Frame()
	if err := tester.Click("候选条"); err != nil {
		t.Fatalf("collapse back to candidate bar: %v", err)
	}
	if bar.expanded {
		t.Fatalf("expected bar to collapse back")
	}
}

func TestEmptyCandidatesStartsInManualFormWithRememberOnlyInNonNativeApp(t *testing.T) {
	var sent []correctionRequest
	bar := newCorrectionBar(correctionUpdate{
		Wrong:       "欧喷口得",
		Candidates:  nil,
		ReplaceMode: "sendinput",
	}, func(req correctionRequest) {
		sent = append(sent, req)
	})
	if !bar.expanded {
		t.Fatalf("expected manual form when no candidates exist")
	}
	w, h := bar.desiredSize()
	tester := ui.NewTester(bar.render, float32(w), float32(h))
	if tester.HasText("仅改这次") || !tester.HasText("记住供以后使用") {
		t.Fatalf("expected non-native manual form to offer remember-only, got %v", tester.Texts())
	}

	if err := tester.Click("记住供以后使用"); err != nil {
		t.Fatalf("click remember-only without right text: %v", err)
	}
	if len(sent) != 0 || bar.message == "" {
		t.Fatalf("expected validation error when right text is empty")
	}
	bar.right = "OpenCode"
	bar.rightState.Set("OpenCode")
	tester.Frame()
	if err := tester.Click("记住供以后使用"); err != nil {
		t.Fatalf("click remember-only with right text: %v", err)
	}
	if len(sent) != 1 || sent[0].Action != "remember_only" || sent[0].Right != "OpenCode" {
		t.Fatalf("unexpected remember_only request: %+v", sent)
	}
}

func TestDigitSelectAndClampBarRect(t *testing.T) {
	var sent []correctionRequest
	bar := newCorrectionBar(correctionUpdate{
		Wrong:       "事物",
		Candidates:  []string{"事务", "事物"},
		ReplaceMode: "sendinput",
	}, func(req correctionRequest) {
		sent = append(sent, req)
	})
	bar.receive(correctionUpdate{Action: "select_digit", Digit: 1})
	if len(sent) != 1 || sent[0].Action != "apply" || sent[0].Right != "事务" {
		t.Fatalf("expected digit 1 selection to apply first candidate, got %+v", sent)
	}

	workArea := mygo.Rectangle{X: 0, Y: 0, Width: 1920, Height: 1040}
	// Normal anchor near top-left places bar below selection.
	x, y := clampBarRect(mygo.Rectangle{X: 200, Y: 100, Width: 60, Height: 22}, workArea, 400, 96)
	if x != 200 || y != 130 {
		t.Fatalf("expected below-anchor placement (200, 130), got (%d, %d)", x, y)
	}
	// Near bottom edge flips above anchor and clamps right edge.
	x, y = clampBarRect(mygo.Rectangle{X: 1800, Y: 990, Width: 60, Height: 22}, workArea, 400, 96)
	if x != 1520 || y != 886 {
		t.Fatalf("expected flipped and clamped placement (1520, 886), got (%d, %d)", x, y)
	}
}

func TestRenderCorrectionScreenshotsIfRequested(t *testing.T) {
	outDir := os.Getenv("LD_RENDER_PREVIEW_DIR")
	if outDir == "" {
		return
	}
	if err := os.MkdirAll(outDir, 0o755); err != nil {
		t.Fatal(err)
	}
	compact := newCorrectionBar(correctionUpdate{
		Wrong:       "瑞迪斯",
		Candidates:  []string{"Redis", "瑞地斯", "锐迪斯"},
		ReplaceMode: "sendinput",
	}, nil)
	cw, ch := compact.desiredSize()
	img := ui.Render(compact.render, cw, ch, 2)
	f, err := os.Create(filepath.Join(outDir, "correction-bar-light.png"))
	if err != nil {
		t.Fatal(err)
	}
	if err := png.Encode(f, img); err != nil {
		t.Fatal(err)
	}
	_ = f.Close()

	compact.setExpanded(true)
	compact.right = "Redis"
	ew, eh := compact.desiredSize()
	img2 := ui.Render(compact.render, ew, eh, 2)
	f2, err := os.Create(filepath.Join(outDir, "correction-form-light.png"))
	if err != nil {
		t.Fatal(err)
	}
	if err := png.Encode(f2, img2); err != nil {
		t.Fatal(err)
	}
	_ = f2.Close()

	longBar := newCorrectionBar(correctionUpdate{
		Wrong:       "泰普斯奎普特",
		Candidates:  []string{"TypeScript", "JavaScript", "TailwindCSS", "LocalDictation", "OpenCode"},
		ReplaceMode: "sendinput",
	}, nil)
	lw, lh := longBar.desiredSize()
	img3 := ui.Render(func() {
		c := ui.Current()
		c.SetTheme(ui.DarkTheme())
		longBar.render()
	}, lw, lh, 2)
	f3, err := os.Create(filepath.Join(outDir, "correction-bar-dark-5.png"))
	if err != nil {
		t.Fatal(err)
	}
	if err := png.Encode(f3, img3); err != nil {
		t.Fatal(err)
	}
	_ = f3.Close()
}

func TestAutoDismissAndHideExpandForPostFinalBar(t *testing.T) {
	bar := newCorrectionBar(correctionUpdate{
		Wrong:         "事物",
		Candidates:    []string{"事务"},
		ReplaceMode:   "sendinput",
		TitlePrefix:   "刚才",
		HideExpand:    true,
		AutoDismissMs: 4500,
	}, nil)
	if !bar.shouldAutoDismiss() {
		t.Fatalf("expected fresh post-final bar to allow auto-dismiss")
	}
	w, h := bar.desiredSize()
	tester := ui.NewTester(bar.render, float32(w), float32(h))
	if !tester.HasText("刚才 「事物」") || tester.HasText("手动改") {
		t.Fatalf("expected post-final prefix and hidden expand button, got %v", tester.Texts())
	}
	if err := tester.Click("记住"); err != nil {
		t.Fatalf("toggle remember: %v", err)
	}
	if bar.shouldAutoDismiss() {
		t.Fatalf("expected interaction to cancel auto-dismiss")
	}
}
