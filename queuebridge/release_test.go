package main

import (
	"bytes"
	"crypto/sha256"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

type releaseMock func(*http.Request) *http.Response

func (mock releaseMock) RoundTrip(r *http.Request) (*http.Response, error) { return mock(r), nil }

func TestReleaseMetadata(t *testing.T) {
	for _, tc := range []struct {
		status     int
		data, want string
	}{
		{200, `{"tag_name":"v1.0.1","draft":true}`, "invalid"},
		{200, `{"tag_name":"1.2.3","prerelease":true}`, "invalid"},
		{200, `{"tag_name":"1.2.3-rc.0"}`, "invalid"},
		{200, `{"tag_name":"v01.01.07"}`, "invalid"},
		{200, `{"tag_name":"1.2.3"}`, ""},
		{200, `{"tag_name":"v1.2.3"}`, ""},
		{200, strings.Repeat("A", 1<<20+2), "invalid"},
		{404, "", "unpublished"}, {403, "", "limited"}, {429, "", "limited"}, {500, "", "network"},
	} {
		client := &http.Client{Transport: releaseMock(func(r *http.Request) *http.Response {
			endpoint := r.URL.String()
			if endpoint != releaseAPI+"/latest" && !(endpoint == releaseWeb+"/latest" && (tc.status == 403 || tc.status == 429)) {
				t.Error("unexpected endpoint")
			}
			if r.Header.Get("Authorization") != "" || r.Header.Get("Cookie") != "" {
				t.Error("unexpected endpoint or credentials")
			}
			return &http.Response{StatusCode: tc.status, Body: io.NopCloser(strings.NewReader(tc.data))}
		})}
		got := lookupRelease(
			request{Op: "check"},
			client,
			t.TempDir(),
			nil,
		)
		if got.Error != tc.want {
			t.Errorf("status %d want %s got %s", tc.status, tc.want, got.Error)
		}
		if tc.want == "" && (len(got.Items) != 1 || got.Items[0].Name != "1.2.3" || got.Items[0].Key != "") {
			t.Error("bad metadata")
		}
	}
}
func TestReleaseDownload(t *testing.T) {
	const asset = "fdshell-1.2.3-x64.msi"
	const data = "synthetic test payload"
	digest := fmt.Sprintf("%x", sha256.Sum256([]byte(data)))
	for _, tc := range []struct{ version, content, want string }{
		{"1.2.3", data, ""}, {"1.2.3", data + "x", "digest"}, {"1.2.3", data[:3], "digest"},
		{"1.2.3", "X" + data[1:], "digest"}, {"1.2.2", data, "changed"},
	} {
		dir := t.TempDir()
		calls := 0
		client := &http.Client{Transport: releaseMock(func(r *http.Request) *http.Response {
			calls++
			body := tc.content
			if r.URL.String() == releaseAPI+"/latest" {
				body = fmt.Sprintf(
					`{"tag_name":"v1.2.3","assets":[{"id":11,"name":"%s","state":"uploaded","size":%d,"digest":"sha256:%s"}]}`,
					asset,
					len(data),
					digest,
				)
			} else if r.URL.String() != releaseAPI+"/assets/11" || r.Header.Get("Accept") != "application/octet-stream" {
				t.Error("wrong asset request")
			}
			return &http.Response{StatusCode: 200, ContentLength: -1, Body: io.NopCloser(strings.NewReader(body))}
		})}
		got := lookupRelease(
			request{Op: "download", Target: tc.version, Key: digest},
			client,
			dir,
			nil,
		)
		if got.Error != tc.want || tc.want == "changed" && calls != 1 {
			t.Errorf("want %s got %s", tc.want, got.Error)
		}
		files, err := os.ReadDir(dir)
		if err != nil || tc.want != "" && len(files) != 0 {
			t.Fatal("residue")
		}
		if tc.want == "" {
			b, err := os.ReadFile(filepath.Join(dir, asset))
			if err != nil || string(b) != data || len(files) != 1 {
				t.Fatal("incorrect download")
			}
		}
	}
}
func TestReleaseRedirect(t *testing.T) {
	src, _ := http.NewRequest(http.MethodGet, releaseAPI+"/assets/7", nil)
	for i, target := range []string{"https://release-assets.githubusercontent.com/a",
		"http://release-assets.githubusercontent.com/a", "https://example.com",
		"https://user@release-assets.githubusercontent.com/a", "https://release-assets.githubusercontent.com.evil.invalid/"} {
		req, err := http.NewRequest(http.MethodGet, target, nil)
		if err != nil || (releaseRedirect(req, []*http.Request{src}) == nil) != (i == 0) {
			t.Fatal("invalid redirect decision")
		}
	}
}

func TestPublicReleaseTag(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		name, location, want string
	}{
		{name: "current version", location: releaseWeb + "/tag/v1.2.3"},
		{name: "preview", location: releaseWeb + "/tag/v1.2.3-beta", want: "invalid"},
		{name: "other project", location: "https://github.com/example/else/releases/tag/v1.2.3", want: "invalid"},
		{name: "wrong domain", location: "https://example.com/tag/v1.2.3", want: "invalid"},
		{name: "query", location: releaseWeb + "/tag/v1.2.3?ref=other", want: "invalid"},
		{name: "directory", location: releaseWeb + "/tag/../latest", want: "invalid"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Parallel()
			calls := 0
			client := &http.Client{Transport: releaseMock(func(r *http.Request) *http.Response {
				calls++
				if r.Method != "HEAD" || r.URL.String() != releaseWeb+"/latest" {
					t.Errorf("unexpected request %s %s", r.Method, r.URL)
				}
				return &http.Response{
					StatusCode: 302,
					Header:     http.Header{"Location": {tc.location}},
					Body:       http.NoBody,
				}
			})}
			got := lookupRelease(
				request{Op: "check", Target: "1.2.3"},
				client,
				t.TempDir(),
				nil,
			)
			if calls != 1 || got.Error != tc.want {
				t.Fatalf("calls=%d error=%q", calls, got.Error)
			}
			if tc.want == "" && (len(got.Items) != 1 || got.Items[0].Name != "1.2.3" || got.Items[0].Key != "") {
				t.Error("invalid current version result")
			}
		})
	}
}

func TestRateLimitedRelease(t *testing.T) {
	t.Parallel()
	const data = "synthetic installer"
	const asset = "fdshell-1.2.3-x64.msi"
	const url = releaseWeb + "/download/v1.2.3/"
	sum := fmt.Sprintf("%x", sha256.Sum256([]byte(data)))
	line := sum + "  " + asset + "\r\n"
	for _, tc := range []struct {
		name, manifest, body, want string
		size                       int64
	}{
		{name: "verified", manifest: line, body: data, size: int64(len(data))},
		{name: "changed bytes", manifest: line, body: data + "x", size: int64(len(data)), want: "digest"},
		{name: "duplicate", manifest: line + line, want: "changed"},
		{name: "invalid digest", manifest: "00  " + asset, want: "changed"},
		{name: "missing checksum", manifest: "", want: "changed"},
		{name: "too large", manifest: line, size: maxInstaller + 1, want: "changed"},
		{name: "wrong asset", manifest: strings.TrimSpace(line) + ".bak", want: "changed"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Parallel()
			downloads := 0
			client := &http.Client{CheckRedirect: releaseRedirect, Transport: releaseMock(func(r *http.Request) *http.Response {
				if r.Header.Get("Authorization") != "" || r.Header.Get("Cookie") != "" {
					t.Error("credentials sent")
				}
				resp := &http.Response{StatusCode: 200, Body: http.NoBody, ContentLength: -1}
				switch r.URL.String() {
				case releaseAPI + "/latest":
					resp.StatusCode = http.StatusTooManyRequests
				case releaseWeb + "/latest":
					resp.StatusCode = 302
					resp.Header = http.Header{"Location": {releaseWeb + "/tag/v1.2.3"}}
				case url + "SHA256SUMS-1.2.3.txt":
					resp.Body = io.NopCloser(strings.NewReader(tc.manifest))
				case url + asset:
					if r.Method == "HEAD" {
						resp.ContentLength = tc.size
					} else {
						downloads++
						resp.Body = io.NopCloser(strings.NewReader(tc.body))
					}
				default:
					t.Error("unexpected release endpoint")
				}
				return resp
			})}
			dir := t.TempDir()
			update := lookupRelease(
				request{Op: "check", Target: "1.2.2"},
				client,
				dir,
				nil,
			)
			if downloads != 0 || len(update.Items) != 1 || update.Items[0].Name != "1.2.3" {
				t.Fatal("check must only read metadata")
			}
			if (update.Items[0].Key == "") != (tc.want == "changed") {
				t.Fatal("incorrect verified download availability")
			}
			got := lookupRelease(
				request{Op: "download", Target: "1.2.3", Key: sum},
				client,
				dir,
				nil,
			)
			if got.Error != tc.want || (tc.want == "changed" && downloads != 0) {
				t.Fatalf("error=%q downloads=%d", got.Error, downloads)
			}
			files, err := os.ReadDir(dir)
			if err != nil || (tc.want != "" && len(files) != 0) || (tc.want == "" && len(files) != 1) {
				t.Fatal("bad installer output")
			}
		})
	}
}

func TestReleaseProgress(t *testing.T) {
	t.Parallel()
	const data = "actual package bytes"
	asset := releaseAsset{
		Name:   "fdshell-1.2.3-x64.msi",
		Digest: fmt.Sprintf("%x", sha256.Sum256([]byte(data))),
		Size:   int64(len(data)),
	}
	cases := []struct {
		name    string
		body    string
		success bool
	}{
		{name: "full", body: data, success: true},
		{name: "truncated", body: data[:10]},
		{name: "oversize", body: data + "!"},
		{name: "wrong digest", body: "X" + data[1:]},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			t.Parallel()
			dir := t.TempDir()
			var report bytes.Buffer
			input := io.MultiReader(strings.NewReader(tc.body[:4]), strings.NewReader(tc.body[4:]))
			err := asset.save(dir, input, &report)
			if (err == nil) != tc.success {
				t.Fatalf("save returned %v", err)
			}
			if !strings.HasPrefix(report.String(), "4\n") {
				t.Fatalf("missing first write: %q", report.String())
			}
			if tc.success && !strings.HasSuffix(report.String(), fmt.Sprintln(len(data))) {
				t.Fatalf("missing final count: %q", report.String())
			}
			files, err := os.ReadDir(dir)
			if err != nil {
				t.Fatal(err)
			}
			if !tc.success && len(files) != 0 {
				t.Fatal("failed download left files behind")
			}
		})
	}
}

func TestReleaseProgressStopsWhenReaderCloses(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	reader, writer := io.Pipe()
	reader.Close()
	defer writer.Close()
	a := releaseAsset{Size: 3, Name: "fdshell-1.2.3-x64.msi"}
	if err := a.save(dir, strings.NewReader("abc"), writer); err != io.ErrClosedPipe {
		t.Fatalf("save returned %v", err)
	}
	files, err := os.ReadDir(dir)
	if err != nil || len(files) != 0 {
		t.Fatal("expected empty cache", err)
	}
}
