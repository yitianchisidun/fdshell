package main

import (
	"context"
	"crypto/sha256"
	"crypto/tls"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"time"
)

// The desktop sends only a version and a digest. Never accept URLs, paths,
// account settings, or Git credentials as release parameters.
const releaseAPI = "https://api.github.com/repos/yitianchisidun/fdshell/releases"
const releaseWeb = "https://github.com/yitianchisidun/fdshell/releases"
const maxInstaller = 512 << 20

var stableTag = regexp.MustCompile("^v?(0|[1-9][0-9]{0,4})[.](0|[1-9][0-9]{0,4})[.](0|[1-9][0-9]{0,4})$")

type releaseAsset struct {
	ID                  int64
	Name, State, Digest string
	Size                int64
}
type githubRelease struct {
	Tag               string `json:"tag_name"`
	Draft, Prerelease bool
	Assets            []releaseAsset
}

func releaseRedirect(r *http.Request, via []*http.Request) error {
	u := r.URL
	if len(via) != 1 {
		return invalid
	}
	origin := via[0].URL.String()
	asset := strings.HasPrefix(origin, releaseAPI+"/assets/") || strings.HasPrefix(origin, releaseWeb+"/download/")
	if !asset ||
		u.Scheme != "https" || u.User != nil || u.Host != "release-assets.githubusercontent.com" {
		return invalid
	}
	return nil
}

func fetchRelease(ctx context.Context, client *http.Client, id int64) (*http.Response, error) {
	path, accept := "/latest", "application/vnd.github+json"
	if id > 0 {
		path, accept = fmt.Sprintf("/assets/%d", id), "application/octet-stream"
	}
	req, err := http.NewRequestWithContext(
		ctx,
		http.MethodGet,
		releaseAPI+path,
		nil,
	)
	if err != nil {
		return nil, err
	}
	req.Header.Set("Accept", accept)
	req.Header.Set("User-Agent", "fdshell-updates")
	return client.Do(req)
}

func (r githubRelease) windows() releaseAsset {
	name := "fdshell-" + strings.TrimPrefix(r.Tag, "v") + "-x64.msi"
	for _, asset := range r.Assets {
		if asset.Name != name || asset.State != "uploaded" || asset.Size <= 0 ||
			asset.Size > maxInstaller || asset.ID <= 0 {
			continue
		}
		hexsum, ok := strings.CutPrefix(asset.Digest, "sha256:")
		sum, err := hex.DecodeString(hexsum)
		if ok && err == nil && len(sum) == sha256.Size {
			asset.Digest = strings.ToLower(hexsum)
			return asset
		}
	}
	return releaseAsset{}
}

var errDigest = errors.New("release digest mismatch")

// Only opted-in downloads prefix the final JSON object with byte counts.
// Count chunks after both the file and hash accepted them. Slow links still
// report their first chunk, and fast links send at most ten updates per second.
type downloadMeter struct {
	out     io.Writer
	size    int64
	written int64
	next    time.Time
}

func (m *downloadMeter) Write(data []byte) (int, error) {
	m.written += int64(len(data))
	if m.written > m.size {
		return 0, errDigest
	}
	now := time.Now()
	if m.written == m.size || !now.Before(m.next) {
		if _, err := fmt.Fprintln(m.out, m.written); err != nil {
			return 0, err
		}
		m.next = now.Add(100 * time.Millisecond)
	}
	return len(data), nil
}

func (asset releaseAsset) save(dir string, src io.Reader, progress io.Writer) error {
	if err := os.MkdirAll(dir, 0700); err != nil {
		return err
	}
	file, err := os.CreateTemp(dir, ".download-*")
	if err != nil {
		return err
	}
	defer os.Remove(file.Name())
	h := sha256.New()
	sink := io.MultiWriter(file, h)
	if progress != nil {
		meter := &downloadMeter{out: progress, size: asset.Size}
		sink = io.MultiWriter(file, h, meter)
	}
	n, copyErr := io.Copy(sink, io.LimitReader(src, asset.Size+1))
	err = file.Close()
	if copyErr != nil {
		return copyErr
	}
	if err != nil {
		return err
	}
	if n != asset.Size || hex.EncodeToString(h.Sum(nil)) != asset.Digest {
		return errDigest
	}
	return os.Rename(file.Name(), filepath.Join(dir, asset.Name))
}

func publicRelease(q request, progress io.Writer) result {
	transport := &http.Transport{
		Proxy:           http.ProxyFromEnvironment,
		TLSClientConfig: &tls.Config{MinVersion: tls.VersionTLS12},
	}
	defer transport.CloseIdleConnections()
	client := &http.Client{Transport: transport, CheckRedirect: releaseRedirect}
	dir, err := os.UserCacheDir()
	if err != nil {
		return result{Error: "local"}
	}
	return lookupRelease(
		q,
		client,
		filepath.Join(dir, "fdshell", "updates"),
		progress,
	)
}

func lookupRelease(q request, client *http.Client, dir string, progress io.Writer) result {
	if q.Op != "check" && q.Op != "download" {
		return result{Error: "input"}
	}
	ctx, cancel := context.WithTimeout(context.Background(), 12*time.Second)
	defer cancel()
	tag, asset, problem := releaseMetadata(ctx, client, q)
	if problem != "" {
		return result{Error: problem}
	}
	version := strings.TrimPrefix(tag, "v")
	if q.Op == "download" {
		if asset.Digest == "" || version != q.Target || asset.Digest != q.Key {
			return result{Error: "changed"}
		}
		download, stop := context.WithTimeout(context.Background(), 5*time.Minute)
		defer stop()
		var file *http.Response
		var err error
		if asset.ID > 0 {
			file, err = fetchRelease(download, client, asset.ID)
		} else {
			file, err = webAsset(
				download,
				client,
				tag,
				asset.Name,
				http.MethodGet,
			)
		}
		if err != nil {
			return result{Error: "network"}
		}
		defer file.Body.Close()
		if file.StatusCode != http.StatusOK {
			return result{Error: "network"}
		}
		if file.ContentLength >= 0 && file.ContentLength != asset.Size {
			return result{Error: "digest"}
		}
		if err = asset.save(dir, file.Body, progress); err != nil {
			if errors.Is(err, errDigest) {
				return result{Error: "digest"}
			}
			return result{Error: "local"}
		}
	}
	return result{Items: []item{{Name: version, Info: tag, Key: asset.Digest, Offset: asset.Size}}}
}

func releaseMetadata(ctx context.Context, client *http.Client, q request) (string, releaseAsset, string) {
	// A normal background check only needs the public stable tag. Avoid
	// consuming the shared REST quota or downloading metadata on each launch.
	triedWeb := q.Op == "check" && stableTag.MatchString(q.Target)
	if triedWeb {
		tag, asset, problem := webRelease(ctx, client, q)
		if problem != "network" {
			return tag, asset, problem
		}
	}
	resp, err := fetchRelease(ctx, client, 0)
	if err != nil {
		return "", releaseAsset{}, "network"
	}
	defer resp.Body.Close()
	switch resp.StatusCode {
	case http.StatusNotFound:
		return "", releaseAsset{}, "unpublished"
	case http.StatusForbidden, http.StatusTooManyRequests:
		if triedWeb {
			return "", releaseAsset{}, "limited"
		}
		return webRelease(ctx, client, q)
	case http.StatusOK:
	default:
		return "", releaseAsset{}, "network"
	}
	var meta githubRelease
	const limit = 1 << 20
	body, err := io.ReadAll(io.LimitReader(resp.Body, limit+1))
	if err != nil || len(body) > limit || json.Unmarshal(body, &meta) != nil ||
		meta.Draft || meta.Prerelease || !stableTag.MatchString(meta.Tag) {
		return "", releaseAsset{}, "invalid"
	}
	return meta.Tag, meta.windows(), ""
}

// Resolve the canonical release without following the redirect or parsing HTML.
// Only a stable tag in this repository is accepted. An unavailable checksum
// still permits notification, never installation.
func webRelease(ctx context.Context, client *http.Client, q request) (string, releaseAsset, string) {
	head := &http.Client{Transport: client.Transport, CheckRedirect: func(*http.Request, []*http.Request) error {
		return http.ErrUseLastResponse
	}}
	req, err := http.NewRequestWithContext(
		ctx,
		http.MethodHead,
		releaseWeb+"/latest",
		nil,
	)
	if err != nil {
		return "", releaseAsset{}, "network"
	}
	req.Header.Set("User-Agent", "fdshell-updates")
	resp, err := head.Do(req)
	if err != nil {
		return "", releaseAsset{}, "network"
	}
	defer resp.Body.Close()
	switch resp.StatusCode {
	case http.StatusFound, http.StatusTemporaryRedirect, http.StatusMovedPermanently, http.StatusSeeOther:
	case http.StatusTooManyRequests, http.StatusForbidden:
		return "", releaseAsset{}, "limited"
	case http.StatusNotFound:
		return "", releaseAsset{}, "unpublished"
	default:
		return "", releaseAsset{}, "network"
	}
	tag, ok := strings.CutPrefix(resp.Header.Get("Location"), releaseWeb+"/tag/")
	if !ok || !stableTag.MatchString(tag) {
		return "", releaseAsset{}, "invalid"
	}
	version := strings.TrimPrefix(tag, "v")
	if (q.Op == "check" && q.Target == version) || (q.Op == "download" && q.Target != version) {
		return tag, releaseAsset{}, ""
	}
	return tag, webInstaller(ctx, client, tag), ""
}

func webAsset(ctx context.Context, client *http.Client, tag, name, method string) (*http.Response, error) {
	req, err := http.NewRequestWithContext(
		ctx,
		method,
		releaseWeb+"/download/"+tag+"/"+name,
		nil,
	)
	if err != nil {
		return nil, err
	}
	req.Header.Set("User-Agent", "fdshell-updates")
	req.Header.Set("Accept", "application/octet-stream")
	return client.Do(req)
}

func webInstaller(ctx context.Context, client *http.Client, tag string) releaseAsset {
	version := strings.TrimPrefix(tag, "v")
	resp, err := webAsset(
		ctx,
		client,
		tag,
		"SHA256SUMS-"+version+".txt",
		http.MethodGet,
	)
	if err != nil {
		return releaseAsset{}
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return releaseAsset{}
	}
	const maxManifest = 32 << 10
	body, err := io.ReadAll(io.LimitReader(resp.Body, maxManifest+1))
	if err != nil || len(body) > maxManifest {
		return releaseAsset{}
	}
	name := "fdshell-" + version + "-x64.msi"
	var digest string
	for line := range strings.SplitSeq(string(body), "\n") {
		sum, file, ok := strings.Cut(strings.TrimSuffix(line, "\r"), "  ")
		if !ok || file != name {
			continue
		}
		data, err := hex.DecodeString(sum)
		if digest != "" || err != nil || len(data) != sha256.Size {
			return releaseAsset{}
		}
		digest = strings.ToLower(sum)
	}
	if digest == "" {
		return releaseAsset{}
	}
	file, err := webAsset(
		ctx,
		client,
		tag,
		name,
		http.MethodHead,
	)
	if err != nil {
		return releaseAsset{}
	}
	defer file.Body.Close()
	if file.StatusCode != http.StatusOK || file.ContentLength < 1 || file.ContentLength > maxInstaller {
		return releaseAsset{}
	}
	return releaseAsset{Name: name, Size: file.ContentLength, Digest: digest}
}
