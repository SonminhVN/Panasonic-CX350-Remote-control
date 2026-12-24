//go:build !windows

package main

import (
	"fmt"
	"os"
)

func warn(text string) { fmt.Fprintln(os.Stderr, text) }
