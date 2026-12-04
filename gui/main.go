package main

import (
	"bufio"
	"fmt"
	"io"
	"os"

	"github.com/egoist/mygo"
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
	selected := os.Args[1]
	saved := ""
	mygo.App.WhenReady(func() {
		window := mygo.NewWindow(mygo.WindowOptions{
			Title: "LocalDictation · 听写键设置",
			Width: 570, Height: 340, MinWidth: 570, MinHeight: 340,
			Content: ui.View(func(c *ui.Context) {
				ui.Column(c).Padding(26).Gap(15).Children(func() {
					ui.Text(c, "按住鼠标侧键，说话就上屏").FontSize(23)
					ui.Text(c, "按一下鼠标侧键识别它，也可以直接选择按键。")
					ui.Text(c, "当前选择  "+selected).FontSize(16)
					ui.Row(c).Gap(10).Children(func() {
						for _, key := range []string{"MOUSE5", "MOUSE4", "F8", "right ctrl"} {
							if ui.Button(c.Key(key), key).Clicked() {
								selected = key
							}
						}
					})
					ui.Text(c, "所选侧键在运行时用于听写，浏览器不会收到这次按键。")
					ui.Text(c, "语音在本机识别，音频和听写内容留在本机。")
					ui.Row(c).Gap(10).Children(func() {
						if ui.Button(c.Key("save"), "保存听写键").Clicked() {
							saved = selected
							mygo.App.Quit()
						}
						if ui.Button(c.Key("cancel"), "关闭").Clicked() {
							mygo.App.Quit()
						}
					})
				})
			}),
		})
		go func() {
			scanner := bufio.NewScanner(os.Stdin)
			for scanner.Scan() {
				key := scanner.Text()
				if key == "MOUSE4" || key == "MOUSE5" {
					window.Update(func() { selected = key })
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
