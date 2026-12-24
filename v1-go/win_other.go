//go:build !windows

package main

import (
	"errors"
	"fmt"
	"os"
	"os/exec"
	"runtime"
)

func runNative(*Native, int, func(string), func(), func(show func())) error {
	return errors.New("chưa có cửa sổ riêng cho hệ điều hành này")
}

func allowForeground() {}

func warn(text string) {
	fmt.Fprintln(os.Stderr, text)
	if runtime.GOOS == "darwin" {
		exec.Command("osascript", "-e", "on run a", "-e", `display dialog (item 1 of a) with title "CX350 RCP" buttons {"OK"}`, "-e", "end run", text).Run()
	}
}
