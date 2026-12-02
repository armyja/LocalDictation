package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"

	"github.com/egoist/mygo"
	"github.com/egoist/mygo/ui"
)

type correction struct {
	Original    string
	Replacement string
}

func runLexicon() error {
	// The live process owns the database. Only the selected action goes back.
	reader := bufio.NewReader(os.Stdin)
	input, err := reader.ReadBytes('\n')
	if err != nil {
		return err
	}
	var entries []correction
	if err := json.Unmarshal(input, &entries); err != nil {
		return err
	}
	var removal *correction
	var selected *correction
	page := 0
	const pageSize = 5
	mygo.App.WhenReady(func() {
		window := mygo.NewWindow(mygo.WindowOptions{
			Title: "LocalDictation · 个人词库",
			Width: 720, Height: 445, MinWidth: 720, MinHeight: 445,
			Content: ui.View(func(c *ui.Context) {
				ui.Column(c).Padding(24).Gap(13).Children(func() {
					ui.Text(c, "个人词库").FontSize(23)
					ui.Text(c, "这里显示通过「记住纠错」确认过的词。词库保存在本机。")
					if len(entries) == 0 {
						ui.Text(c, "还没有确认过纠错。")
						return
					}
					if selected != nil {
						ui.Text(c, "要移除这条纠错吗？")
						ui.Text(c, shortWord(selected.Original)+" → "+shortWord(selected.Replacement))
						ui.Row(c).Gap(12).Children(func() {
							if ui.Button(c.Key("confirm"), "确认移除").Clicked() {
								removal = selected
								mygo.App.Quit()
							}
							if ui.Button(c.Key("cancel"), "取消").Clicked() {
								selected = nil
							}
						})
						return
					}
					for i := page * pageSize; i < min(len(entries), (page+1)*pageSize); i++ {
						entry := &entries[i]
						ui.Row(c.Key(entry.Original)).Gap(12).AlignItems(ui.Center).Children(func() {
							if ui.Button(c.Key(entry.Original+"-remove"), "移除").Clicked() {
								selected = entry
							}
							ui.Text(c, shortWord(entry.Original)+" → "+shortWord(entry.Replacement))
						})
					}
					ui.Row(c).Gap(12).AlignItems(ui.Center).Children(func() {
						pages := (len(entries) + pageSize - 1) / pageSize
						if page > 0 && ui.Button(c.Key("previous"), "上一页").Clicked() {
							page--
						}
						ui.Text(c, fmt.Sprintf("%d / %d 页 · %d 条", page+1, pages, len(entries)))
						if page+1 < pages && ui.Button(c.Key("next"), "下一页").Clicked() {
							page++
						}
					})
				})
			}),
		})
		go func() {
			// Closing the parent pipe also closes this window.
			_, _ = reader.ReadByte()
			window.Update(func() { mygo.App.Quit() })
		}()
	})
	if err := mygo.App.Run(); err != nil {
		return err
	}
	if removal != nil {
		return json.NewEncoder(os.Stdout).Encode(removal)
	}
	return nil
}

func shortWord(word string) string {
	characters := []rune(word)
	if len(characters) <= 16 {
		return word
	}
	return string(characters[:16]) + "…"
}
