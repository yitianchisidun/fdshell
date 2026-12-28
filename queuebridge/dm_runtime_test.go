package main

import (
	"archive/zip"
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func dmFixture(t *testing.T, entry string) (dmImage, []byte) {
	t.Helper()
	var b bytes.Buffer
	w := zip.NewWriter(&b)
	f, err := w.Create(entry)
	if err != nil {
		t.Fatal(err)
	}
	if _, err = f.Write([]byte("java")); err != nil {
		t.Fatal(err)
	}
	if err = w.Close(); err != nil {
		t.Fatal(err)
	}
	tree := sha256.Sum256([]byte(fmt.Sprintf("%x  %s\n", sha256.Sum256([]byte("java")), entry)))
	return dmImage{
		Tag: "v0.1.62", File: "runtime.zip", Size: int64(b.Len()),
		Tree: fmt.Sprintf("%x", tree), SHA256: fmt.Sprintf("%x", sha256.Sum256(b.Bytes())),
	}, b.Bytes()
}

func TestDMRuntimeOfflineAndRepair(t *testing.T) {
	t.Parallel()
	img, b := dmFixture(t, "bin/java.exe")
	dir, src := t.TempDir(), t.TempDir()
	zipPath := filepath.Join(src, img.File)
	if err := os.WriteFile(zipPath, b, 0600); err != nil {
		t.Fatal(err)
	}
	java, problem := img.prepare(dir, src)
	if problem != "" {
		t.Fatal(problem)
	}
	extra := filepath.Join(filepath.Dir(java), "extra.dll")
	if err := os.WriteFile(extra, b, 0600); err != nil {
		t.Fatal(err)
	}
	if _, problem = img.prepare(dir, src); problem != "" {
		t.Fatal(problem)
	}
	if _, err := os.Stat(extra); !os.IsNotExist(err) {
		t.Fatal("untrusted file left in image")
	}
	if err := os.WriteFile(java, b, 0600); err != nil {
		t.Fatal(err)
	}
	if _, problem = img.prepare(dir, src); problem != "" {
		t.Fatal(problem)
	}
	if err := os.Remove(zipPath); err != nil {
		t.Fatal(err)
	}
	if _, problem = img.prepare(dir, src); problem != "" {
		t.Fatal(problem)
	}
}

func TestDMRuntimeLocalArchive(t *testing.T) {
	t.Parallel()
	img, b := dmFixture(t, "bin/java.exe")
	wrong := bytes.Clone(b)
	wrong[10] ^= 1
	for _, tc := range []struct {
		name string
		data []byte
		want string
	}{
		{"missing", nil, "missing"},
		{"oversize", append(bytes.Clone(b), 0), "digest"},
		{"truncated", b[:len(b)-1], "digest"},
		{"wrong bytes", wrong, "digest"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Parallel()
			dir, src := t.TempDir(), t.TempDir()
			if tc.data != nil {
				if err := os.WriteFile(filepath.Join(src, img.File), tc.data, 0600); err != nil {
					t.Fatal(err)
				}
			}
			if java, problem := img.prepare(dir, src); problem != tc.want || java != "" {
				t.Fatalf("got %q %q want %q", java, problem, tc.want)
			}
			if entries, err := os.ReadDir(dir); err != nil || len(entries) != 0 {
				t.Fatal("partial files left behind")
			}
		})
	}
}

func TestDMRuntimeRejectInvalidPaths(t *testing.T) {
	t.Parallel()
	for _, name := range []string{"../escape", "bin/../../escape", "/absolute", "X:/file", "bin\\evil"} {
		t.Run(strings.ReplaceAll(name, "/", "_"), func(t *testing.T) {
			img, b := dmFixture(t, name)
			dir := t.TempDir()
			if err := os.WriteFile(filepath.Join(dir, img.File), b, 0600); err != nil {
				t.Fatal(err)
			}
			if _, problem := img.prepare(t.TempDir(), dir); problem != "digest" {
				t.Fatal("accepted invalid path")
			}
		})
	}
}

func TestDMRuntimeImage(t *testing.T) {
	var img dmImage
	if err := json.Unmarshal(dmManifest, &img); err != nil {
		t.Fatal(err)
	}
	if !stableTag.MatchString(img.Tag) || !strings.HasPrefix(img.Tag, "v") || len(img.Tree) != 64 ||
		len(img.SHA256) != 64 || img.Size <= 0 || img.Size > 64<<20 || filepath.Base(img.File) != img.File {
		t.Fatal("invalid runtime manifest")
	}
	src := filepath.Join("..", "dist")
	if _, err := os.Stat(filepath.Join(src, img.File)); os.IsNotExist(err) {
		t.Skip("run scripts/dm_bundle.py --runtime first")
	}
	if _, problem := img.prepare(t.TempDir(), src); problem != "" {
		t.Fatal(problem)
	}
}
