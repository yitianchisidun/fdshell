// The only downloadable executable component is pinned at build time. Never
// accept a URL, digest, account or destination from a database profile.
package main

import (
	"archive/zip"
	"context"
	"crypto/sha256"
	"crypto/tls"
	_ "embed"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"io/fs"
	"net/http"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"time"
)

//go:embed dm_runtime.json
var dmManifest []byte

type dmImage struct {
	Tag, File, SHA256, Tree string
	Size                    int64
}

func dmRuntime(q request) result {
	var img dmImage
	cache, err := os.UserCacheDir()
	if err != nil || q.Op != "prepare" || !filepath.IsAbs(q.Local) || json.Unmarshal(dmManifest, &img) != nil {
		return result{Error: "local"}
	}
	transport := &http.Transport{Proxy: http.ProxyFromEnvironment, TLSClientConfig: &tls.Config{MinVersion: tls.VersionTLS12}}
	defer transport.CloseIdleConnections()
	client := &http.Client{Transport: transport, CheckRedirect: releaseRedirect, Timeout: 2 * time.Minute}
	dir := filepath.Join(cache, "fdshell", "drivers")
	java, problem := img.prepare(client, dir, q.Local)
	if problem != "" {
		return result{Error: problem}
	}
	return result{Items: []item{{Name: java}}}
}

func (img dmImage) prepare(client *http.Client, dir, bundle string) (string, string) {
	root := filepath.Join(dir, "jre-"+img.Tree[:16])
	java := filepath.Join(root, "bin", "java.exe")
	if img.valid(root) {
		return java, ""
	}
	if os.MkdirAll(dir, 0700) != nil {
		return "", "local"
	}
	tmp, err := os.MkdirTemp(dir, ".runtime-")
	if err != nil {
		return "", "local"
	}
	defer os.RemoveAll(tmp)
	file, problem := img.archive(client, tmp, []string{bundle, dir})
	if problem != "" {
		return "", problem
	}
	staged := filepath.Join(tmp, "image")
	if !img.extract(file, staged) {
		return "", "digest"
	}
	// A concurrent requester may already have published the same verified tree.
	if os.Rename(staged, root) != nil && !img.valid(root) {
		// Preserve unexpected user files. Never execute or recursively remove an
		// existing installation with a mismatching digest.
		if os.Rename(root, tmp+".invalid") != nil || os.Rename(staged, root) != nil {
			if !img.valid(root) {
				return "", "local"
			}
		}
	}
	return java, ""
}

func (img dmImage) archive(client *http.Client, tmp string, folders []string) (string, string) {
	for _, folder := range folders {
		path := filepath.Join(folder, img.File)
		if info, err := os.Lstat(path); err == nil {
			if !info.Mode().IsRegular() || info.Size() != img.Size {
				return "", "digest"
			}
			return path, ""
		} else if !os.IsNotExist(err) {
			return "", "local"
		}
	}
	response, err := webAsset(
		context.Background(),
		client,
		img.Tag,
		img.File,
		http.MethodGet,
	)
	if err != nil {
		return "", "network"
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK {
		return "", "network"
	}
	if response.ContentLength >= 0 && response.ContentLength != img.Size {
		return "", "digest"
	}
	file, err := os.CreateTemp(tmp, "runtime-*.zip")
	if err != nil {
		return "", "local"
	}
	size, copyErr := io.Copy(file, io.LimitReader(response.Body, img.Size+1))
	if err = file.Close(); err != nil || copyErr != nil {
		return "", "network"
	}
	if size != img.Size {
		return "", "digest"
	}
	return file.Name(), ""
}

func (img dmImage) extract(path, root string) bool {
	file, err := os.Open(path)
	if err != nil {
		return false
	}
	defer file.Close()
	sum := sha256.New()
	size, err := io.Copy(sum, io.LimitReader(file, img.Size+1))
	if err != nil || size != img.Size || hex.EncodeToString(sum.Sum(nil)) != img.SHA256 {
		return false
	}
	archive, err := zip.NewReader(file, size)
	if err != nil || len(archive.File) > 512 {
		return false
	}
	remaining := int64(160 << 20)
	for _, entry := range archive.File {
		if !entry.Mode().IsRegular() || !fs.ValidPath(entry.Name) || !filepath.IsLocal(entry.Name) ||
			strings.ContainsAny(entry.Name, "\\:") || entry.UncompressedSize64 > uint64(remaining) {
			return false
		}
		remaining -= int64(entry.UncompressedSize64)
		out := filepath.Join(root, entry.Name)
		if err = os.MkdirAll(filepath.Dir(out), 0700); err != nil {
			return false
		}
		if !expandMember(entry, out) {
			return false
		}
	}
	return img.valid(root)
}

func expandMember(entry *zip.File, path string) bool {
	src, err := entry.Open()
	if err != nil {
		return false
	}
	defer src.Close()
	dst, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0600)
	if err != nil {
		return false
	}
	n, err := io.Copy(dst, io.LimitReader(src, int64(entry.UncompressedSize64)+1))
	return dst.Close() == nil && err == nil && n == int64(entry.UncompressedSize64)
}

// Validate the entire image, including DLLs, providers, trust store and extra
// files. A matching java.exe alone says nothing about the loaded VM.
func (img dmImage) valid(root string) bool {
	names := []string{}
	budget := int64(160 << 20)
	err := filepath.WalkDir(root, func(path string, entry fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if entry.IsDir() {
			return nil
		}
		info, err := entry.Info()
		if err != nil || !info.Mode().IsRegular() || len(names) >= 512 || info.Size() > budget {
			return invalid
		}
		budget -= info.Size()
		name, err := filepath.Rel(root, path)
		if err != nil {
			return err
		}
		names = append(names, filepath.ToSlash(name))
		return nil
	})
	if err != nil {
		return false
	}
	sort.Strings(names)
	tree := sha256.New()
	for _, name := range names {
		f, err := os.Open(filepath.Join(root, name))
		if err != nil {
			return false
		}
		hash := sha256.New()
		_, err = io.Copy(hash, io.LimitReader(f, (160<<20)+1))
		if f.Close() != nil || err != nil {
			return false
		}
		fmt.Fprintf(tree, "%x  %s\n", hash.Sum(nil), name)
	}
	return hex.EncodeToString(tree.Sum(nil)) == img.Tree
}
