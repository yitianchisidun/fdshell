package main

import (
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
			if r.URL.String() != releaseAPI+"/latest" || r.Header.Get("Authorization") != "" || r.Header.Get("Cookie") != "" {
				t.Error("unexpected endpoint or credentials")
			}
			return &http.Response{StatusCode: tc.status, Body: io.NopCloser(strings.NewReader(tc.data))}
		})}
		got := lookupRelease(request{Op: "check"}, client, t.TempDir())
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
		got := lookupRelease(request{Op: "download", Target: tc.version, Key: digest}, client, dir)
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
