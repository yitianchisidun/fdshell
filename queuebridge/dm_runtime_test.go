package main

import (
	"archive/zip"
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
)

type dmFetch func(*http.Request) (*http.Response, error)

func (f dmFetch) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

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
	client := &http.Client{Transport: dmFetch(func(r *http.Request) (*http.Response, error) {
		t.Fatal("unexpected network access")
		return nil, invalid
	})}
	zipPath := filepath.Join(src, img.File)
	if err := os.WriteFile(zipPath, b, 0600); err != nil {
		t.Fatal(err)
	}
	java, problem := img.prepare(client, dir, src)
	if problem != "" {
		t.Fatal(problem)
	}
	extra := filepath.Join(filepath.Dir(java), "extra.dll")
	if err := os.WriteFile(extra, b, 0600); err != nil {
		t.Fatal(err)
	}
	if _, problem = img.prepare(client, dir, src); problem != "" {
		t.Fatal(problem)
	}
	if _, err := os.Stat(extra); !os.IsNotExist(err) {
		t.Fatal("untrusted file left in image")
	}
	if err := os.WriteFile(java, b, 0600); err != nil {
		t.Fatal(err)
	}
	if _, problem = img.prepare(client, dir, src); problem != "" {
		t.Fatal(problem)
	}
	if err := os.Remove(zipPath); err != nil {
		t.Fatal(err)
	}
	if _, problem = img.prepare(client, dir, src); problem != "" {
		t.Fatal(problem)
	}
}

func TestDMRuntimeDownload(t *testing.T) {
	t.Parallel()
	img, b := dmFixture(t, "bin/java.exe")
	for _, tc := range []struct{ name, want string }{
		{"success", ""}, {"network", "network"}, {"status", "network"}, {"oversize", "digest"},
		{"truncated", "digest"}, {"wrong bytes", "digest"}, {"length", "digest"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Parallel()
			dir, src := t.TempDir(), t.TempDir()
			var calls atomic.Int32
			client := &http.Client{Transport: dmFetch(func(r *http.Request) (*http.Response, error) {
				calls.Add(1)
				if r.URL.String() != releaseWeb+"/download/"+img.Tag+"/"+img.File || r.Method != "GET" ||
					r.Header.Get("Authorization") != "" || r.Header.Get("Cookie") != "" || r.Body != nil {
					t.Fatal("unexpected download request")
				}
				data := bytes.Clone(b)
				resp := &http.Response{StatusCode: 200, ContentLength: -1}
				switch tc.name {
				case "network":
					return nil, errors.New("offline")
				case "status":
					resp.StatusCode = 404
				case "oversize":
					data = append(data, 0)
				case "truncated":
					data = data[:len(b)-1]
				case "wrong bytes":
					data[10] ^= 1
				case "length":
					resp.ContentLength = img.Size + 5
				}
				resp.Body = io.NopCloser(bytes.NewReader(data))
				return resp, nil
			})}
			if _, problem := img.prepare(client, dir, src); problem != tc.want {
				t.Fatalf("got %q want %q", problem, tc.want)
			}
			if tc.want != "" {
				if entries, err := os.ReadDir(dir); err != nil || len(entries) != 0 {
					t.Fatal("partial files left behind")
				}
			} else if _, problem := img.prepare(client, dir, src); problem != "" {
				t.Fatal(problem)
			}
			if calls.Load() != 1 {
				t.Fatalf("downloaded %d times", calls.Load())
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
			if _, problem := img.prepare(nil, t.TempDir(), dir); problem != "digest" {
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
	if _, problem := img.prepare(nil, t.TempDir(), src); problem != "" {
		t.Fatal(problem)
	}
	// Exercise the online path with the same bytes as the offline package,
	// without depending on a release that has not yet been published.
	var calls atomic.Int32
	client := &http.Client{Transport: dmFetch(func(r *http.Request) (*http.Response, error) {
		calls.Add(1)
		if r.URL.String() != releaseWeb+"/download/"+img.Tag+"/"+img.File {
			t.Fatal("unexpected release URL")
		}
		f, err := os.Open(filepath.Join(src, img.File))
		if err != nil {
			return nil, err
		}
		return &http.Response{StatusCode: 200, ContentLength: img.Size, Body: f}, nil
	})}
	dir, bundle := t.TempDir(), t.TempDir()
	for range 2 {
		if _, problem := img.prepare(client, dir, bundle); problem != "" {
			t.Fatal(problem)
		}
	}
	if calls.Load() != 1 {
		t.Fatal("validated image was fetched again")
	}
}
