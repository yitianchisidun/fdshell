package main

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestInstallPlan(t *testing.T) {
	for _, tt := range []struct {
		current, next string
		valid         bool
	}{
		{"0.1.9", "0.1.10", true}, {"1.2.0", "1.2.0", false}, {"1.2.0", "1.1.9", false},
		{"1.2.0", "1.3.0", true}, {"1.2.3", "2.0.0", true}, {"1.2.3", "v2.0.0", false},
		{"1.0.1", "2.0.0/../x", false}, {"1.0.1", "2.0.0-rc", false}, {"", "1.2.3", false},
	} {
		plan := installPlan{Current: tt.current, Version: tt.next, Digest: strings.Repeat("a", 64), Size: 1}
		if plan.valid() != tt.valid {
			t.Errorf("%q to %q: want %v", tt.current, tt.next, tt.valid)
		}
	}
	var out bytes.Buffer
	installUpdate(strings.NewReader("{}\ncommit\n"), &out)
	if out.String() != "invalid\n" {
		t.Fatal("invalid request accepted")
	}
}

func TestInstallLocksVerifiedContents(t *testing.T) {
	root := t.TempDir()
	t.Setenv("LOCALAPPDATA", root)
	dir := filepath.Join(root, "fdshell", "updates")
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	file := filepath.Join(dir, "fdshell-0.1.2-x64.msi")
	data := []byte("fixture")
	sum := sha256.Sum256(data)
	p := installPlan{Current: "0.1.1", Version: "0.1.2", Size: int64(len(data)), Digest: hex.EncodeToString(sum[:])}
	if err := os.WriteFile(file, data, 0600); err != nil {
		t.Fatal(err)
	}
	f, err := p.lock()
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(file, []byte("changed"), 0600); err == nil {
		t.Error("installer not locked")
	}
	if err := f.Close(); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(file, []byte("changed"), 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := p.lock(); !errors.Is(err, errDigest) {
		t.Error("modified payload accepted")
	}
	p.Size = maxInstaller + 1
	if p.valid() {
		t.Error("oversized installer accepted")
	}
}
