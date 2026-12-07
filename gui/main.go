package main

import (
	"bufio"
	"fmt"
	"io"
	"os"

	"github.com/egoist/mygo"
	s "github.com/egoist/mygo/style"
	"github.com/egoist/mygo/ui"
)

func main() {
	if len(os.Args) != 2 {
		os.Exit(2)
	}
	if os.Args[1] == "--lexicon" {
		if err := runLexicon(); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		return
	}
	if os.Args[1] == "--settings" {
		if err := runSettings(); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		return
	}
	if os.Args[1] == "--correction" {
		if err := runCorrection(); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		return
	}
	selected := ui.NewSignal(os.Args[1])
	saved := ""
	mygo.App.WhenReady(func() {
		window := mygo.NewWindow(mygo.WindowOptions{
			Title: "LocalDictation · 听写键设置",
			Width: 570, Height: 340, MinWidth: 570, MinHeight: 340,
			Content: ui.View(func() {
				ui.DynamicOn(selected.Get, func(value string) {
					ui.Column().Style(s.Padding(26), s.Gap(15)).Children(func() {
						ui.Text("按住鼠标侧键，说话就上屏").Style(s.FontSize(23))
						ui.Text("按一下鼠标侧键识别它，也可以直接选择按键。")
						ui.Text("当前选择  " + value).Style(s.FontSize(16))
						ui.Row().Style(s.Gap(10)).Children(func() {
							for _, key := range []string{"MOUSE5", "MOUSE4", "F8", "right ctrl"} {
								ui.Button(key).Key(key).OnClick(func() {
									selected.Set(key)
								})
							}
						})
						ui.Text("所选侧键在运行时用于听写，浏览器不会收到这次按键。")
						ui.Text("语音在本机识别，音频和听写内容留在本机。")
						ui.Row().Style(s.Gap(10)).Children(func() {
							ui.Button("保存听写键").Key("save").OnClick(func() {
								saved = selected.Peek()
								mygo.App.Quit()
							})
							ui.Button("关闭").Key("cancel").OnClick(func() {
								mygo.App.Quit()
							})
						})
					})
				})
			}),
		})
		go func() {
			scanner := bufio.NewScanner(os.Stdin)
			for scanner.Scan() {
				key := scanner.Text()
				if key == "MOUSE4" || key == "MOUSE5" {
					window.Update(func() { selected.Set(key) })
				}
			}
			window.Update(func() { mygo.App.Quit() })
		}()
	})
	if err := mygo.App.Run(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	if _, err := io.WriteString(os.Stdout, saved); err != nil {
		os.Exit(1)
	}
}
