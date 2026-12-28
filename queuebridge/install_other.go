//go:build !windows

package main

import "io"

func installUpdate(in io.Reader, out io.Writer) {
	_, _ = io.WriteString(out, "unsupported\n")
}
