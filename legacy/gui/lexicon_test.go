package main

import (
	"testing"

	"github.com/egoist/mygo/ui"
)

func TestEditingIndividualLexiconWordShowsItsEditor(t *testing.T) {
	view := &lexiconWindow{groups: []wordGroup{{
		Term:       "Redis",
		Automatic:  []string{"瑞迪斯"},
		Candidates: []string{"瑞迪思"},
	}}}
	view.ensureSignals()
	tester := ui.NewTester(func() {
		ui.Dynamic(func() {
			view.revision.Get()
			view.render()
		})
	}, 900, 720)

	if !tester.HasText("编辑") {
		t.Fatalf("expected an edit button, got %v", tester.Texts())
	}
	if err := tester.Click("编辑"); err != nil {
		t.Fatalf("click edit: %v", err)
	}
	tester.Frame()

	for _, text := range []string{"编辑词条 · Redis", "正确写法", "Redis", "自动替换", "只作候选"} {
		if !tester.HasText(text) {
			t.Fatalf("editor is missing %q; rendered texts: %v", text, tester.Texts())
		}
	}
	if tester.HasText("搜索正确写法或识别变体") {
		t.Fatalf("expected the list to be replaced by the selected term's editor")
	}
	if got := view.automatic.Peek(); got != "瑞迪斯" {
		t.Fatalf("automatic aliases were not loaded: got %q", got)
	}
	if got := view.candidates.Peek(); got != "瑞迪思" {
		t.Fatalf("candidate aliases were not loaded: got %q", got)
	}
}

func TestEmbeddedPersonalLexiconEditButtonRefreshesSettingsView(t *testing.T) {
	settings := &settingsWindow{
		page:     "dictionary",
		revision: ui.NewSignal(uint64(0)),
		dictionary: lexiconWindow{groups: []wordGroup{{
			Term:       "Redis",
			Automatic:  []string{"瑞迪斯"},
			Candidates: []string{"瑞迪思"},
		}}},
	}
	settings.dictionary.ensureSignals()
	tester := ui.NewTester(func() {
		ui.Dynamic(func() {
			settings.revision.Get()
			settings.render()
		})
	}, 1100, 760)

	if !tester.HasText("新增词条") {
		t.Fatalf("expected the embedded dictionary list, got %v", tester.Texts())
	}
	if err := tester.Click("编辑"); err != nil {
		t.Fatalf("click edit: %v", err)
	}
	tester.Frame()

	if !settings.dictionary.editing {
		t.Fatal("click handler did not select the requested dictionary entry")
	}
	if !tester.HasText("编辑词条 · Redis") || !tester.HasText("正确写法") {
		t.Fatalf("embedded settings did not switch to the editor form: %v", tester.Texts())
	}
	if tester.HasText("新增词条") {
		t.Fatalf("the embedded list remained visible after editing: %v", tester.Texts())
	}
	if got := settings.dictionary.automatic.Peek(); got != "瑞迪斯" {
		t.Fatalf("automatic aliases were not loaded: got %q", got)
	}
}
