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
	if len(via) != 1 || !strings.HasPrefix(via[0].URL.String(), releaseAPI+"/assets/") ||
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

func (asset releaseAsset) save(dir string, src io.Reader) error {
	if err := os.MkdirAll(dir, 0700); err != nil {
		return err
	}
	file, err := os.CreateTemp(dir, ".download-*")
	if err != nil {
		return err
	}
	defer os.Remove(file.Name())
	h := sha256.New()
	n, copyErr := io.Copy(io.MultiWriter(file, h), io.LimitReader(src, asset.Size+1))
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

func publicRelease(q request) result {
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
	return lookupRelease(q, client, filepath.Join(dir, "fdshell", "updates"))
}

func lookupRelease(q request, client *http.Client, dir string) result {
	if q.Op != "check" && q.Op != "download" {
		return result{Error: "input"}
	}
	ctx, cancel := context.WithTimeout(context.Background(), 12*time.Second)
	defer cancel()
	resp, err := fetchRelease(ctx, client, 0)
	if err != nil {
		return result{Error: "network"}
	}
	defer resp.Body.Close()
	switch resp.StatusCode {
	case http.StatusNotFound:
		return result{Error: "unpublished"}
	case http.StatusForbidden, http.StatusTooManyRequests:
		return result{Error: "limited"}
	case http.StatusOK:
	default:
		return result{Error: "network"}
	}
	var meta githubRelease
	const limit = 1 << 20
	body, err := io.ReadAll(io.LimitReader(resp.Body, limit+1))
	if err != nil || len(body) > limit || json.Unmarshal(body, &meta) != nil ||
		meta.Draft || meta.Prerelease || !stableTag.MatchString(meta.Tag) {
		return result{Error: "invalid"}
	}
	asset := meta.windows()
	version := strings.TrimPrefix(meta.Tag, "v")
	if q.Op == "download" {
		if asset.ID == 0 || version != q.Target || asset.Digest != q.Key {
			return result{Error: "changed"}
		}
		download, stop := context.WithTimeout(context.Background(), 5*time.Minute)
		defer stop()
		file, err := fetchRelease(download, client, asset.ID)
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
		if err = asset.save(dir, file.Body); err != nil {
			if errors.Is(err, errDigest) {
				return result{Error: "digest"}
			}
			return result{Error: "local"}
		}
	}
	return result{Items: []item{{Name: version, Info: meta.Tag, Key: asset.Digest, Offset: asset.Size}}}
}
