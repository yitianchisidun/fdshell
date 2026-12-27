package main

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"strconv"
	"strings"
	"time"
)

// Keep search separate from Engine access. Never forward a daemon credential,
// private registry reference, proxy link from the response or arbitrary URL.
const hubEndpoint = "https://hub.docker.com/v2/"

var hubName = regexp.MustCompile("^[a-z0-9][a-z0-9_.-]*(/[a-z0-9][a-z0-9_.-]*)?$")
var hubTag = regexp.MustCompile("^[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}$")
var hubHash = regexp.MustCompile("^sha256:[0-9a-f]{64}$")

func hubURL(q request) (string, error) {
	if q.Partition < 1 || q.Partition > 10000 || len(q.Target) > 180 || !hubName.MatchString(q.Target) {
		return "", invalid
	}
	values := url.Values{"page": {strconv.Itoa(q.Partition)}, "page_size": {"20"}}
	switch q.Op {
	case "search":
		values.Set("query", q.Target)
		if q.Key == "official" {
			values.Set("is_official", "true")
		}
		return hubEndpoint + "search/repositories/?" + values.Encode(), nil
	case "tags":
		ns, repo, ok := strings.Cut(q.Target, "/")
		if !ok {
			ns, repo = "library", q.Target
		}
		if q.Key != "" {
			if !hubTag.MatchString(q.Key) {
				return "", invalid
			}
			values.Set("name", q.Key)
		}
		return hubEndpoint + "namespaces/" + ns + "/repositories/" + repo + "/tags?" + values.Encode(), nil
	}
	return "", invalid
}

type catalog struct {
	Count   int
	Results []struct {
		Repo         string `json:"repo_name"`
		Description  string `json:"short_description"`
		Official     bool   `json:"is_official"`
		Downloads    int64  `json:"pull_count"`
		Name, Digest string
		Updated      string `json:"last_updated"`
		Images       []struct {
			OS, Architecture, Variant string
			Size                      int64
		}
	}
}
type hubEntry struct {
	Name, Description, Digest string
	Official                  bool
	Updated, Downloads        int64
	Platforms                 []string
}
type hubPage struct {
	Count   int
	Entries []hubEntry
}

func readCatalog(r io.Reader, op string) (*hubPage, error) {
	const max = 4 << 20
	data, err := io.ReadAll(io.LimitReader(r, max+1))
	if err != nil || len(data) > max {
		return nil, errSize
	}
	var src catalog
	if json.Unmarshal(data, &src) != nil || src.Results == nil || len(src.Results) > 20 || src.Count < 0 {
		return nil, invalid
	}
	page := &hubPage{Count: src.Count, Entries: []hubEntry{}}
	for _, s := range src.Results {
		v := hubEntry{Platforms: []string{}}
		if op == "search" {
			if len(s.Repo) > 180 || !hubName.MatchString(s.Repo) {
				continue
			}
			v.Name = s.Repo
			v.Official = s.Official
			v.Downloads = s.Downloads
			v.Description = strings.Join(strings.Fields(s.Description), " ")
		} else {
			if !hubTag.MatchString(s.Name) {
				continue
			}
			v.Name = s.Name
			if hubHash.MatchString(s.Digest) {
				v.Digest = s.Digest
			}
			if t, e := time.Parse(time.RFC3339Nano, s.Updated); e == nil {
				v.Updated = t.UnixMilli()
			}
			seen := map[string]bool{}
			for _, im := range s.Images {
				if im.OS == "" || im.Architecture == "" || im.Architecture == "unknown" || im.OS == "unknown" {
					continue
				}
				name := im.OS + "/" + im.Architecture
				if im.Variant != "" {
					name += "/" + im.Variant
				}
				if seen[name] || len(name) > 80 || len(v.Platforms) >= 64 {
					continue
				}
				seen[name] = true
				if im.Size > 0 {
					name += "  " + strconv.FormatFloat(float64(im.Size)/(1<<20), 'f', 1, 64) + " MiB"
				}
				v.Platforms = append(v.Platforms, name)
			}
		}
		page.Entries = append(page.Entries, v)
	}
	return page, nil
}

func discover(q request) result {
	path, err := hubURL(q)
	if err != nil {
		return result{Error: "input"}
	}
	ctx, cancel := context.WithTimeout(context.Background(), 16*time.Second)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, path, nil)
	if err != nil {
		return result{Error: "input"}
	}
	client := http.Client{CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	resp, err := client.Do(req)
	if err != nil {
		return result{Error: "offline"}
	}
	defer resp.Body.Close()
	switch resp.StatusCode {
	case 429:
		return result{Error: "rate"}
	case 404:
		return result{Error: "missing"}
	case 200:
	default:
		return result{Error: "offline"}
	}
	page, err := readCatalog(resp.Body, q.Op)
	if err != nil {
		return result{Error: "offline"}
	}
	return result{Hub: page}
}
