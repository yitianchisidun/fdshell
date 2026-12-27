package main

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"io"
	"net/http"
	"regexp"
	"strings"
	"time"
	"unicode/utf8"

	"gopkg.in/yaml.v3"
)

var projectName = regexp.MustCompile("^[a-z0-9][a-z0-9_-]{0,62}$")
var rawSource = regexp.MustCompile("^https://raw[.]githubusercontent[.]com/[A-Za-z0-9_-]+/[A-Za-z0-9_.-]+/[A-Za-z0-9_./-]+[.]ya?ml$")
var registryName = regexp.MustCompile("^[a-zA-Z0-9][a-zA-Z0-9.-]*(:[0-9]{1,5})?$")

// Fetch a public file, never a checkout, hook or credential helper.
func publicFile(q request) result {
	bad := result{Error: "input"}
	if !rawSource.MatchString(q.Target) || strings.Contains(q.Target, "..") || len(q.Target) > 1024 {
		return bad
	}
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	req, err := http.NewRequestWithContext(
		ctx,
		http.MethodGet,
		q.Target,
		nil,
	)
	if err != nil {
		return bad
	}
	client := http.Client{CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	res, err := client.Do(req)
	if err != nil {
		return result{Error: "offline"}
	}
	defer res.Body.Close()
	if res.StatusCode != http.StatusOK {
		return result{Error: "missing"}
	}
	data, err := io.ReadAll(io.LimitReader(res.Body, (256<<10)+1))
	if err != nil || len(data) > 256<<10 || !utf8.Valid(data) {
		return bad
	}
	return result{Items: []item{{Body: data}}}
}

func registryHeader(q request) (string, error) {
	if q.Payload == "" && q.User == "" {
		return "", nil
	}
	server, _, ok := strings.Cut(q.Target, "/")
	explicit := strings.ContainsAny(server, ".:") || server == "localhost"
	if !ok || !explicit || !registryName.MatchString(server) {
		return "", invalid
	}
	if q.Key != server || q.User == "" || q.Payload == "" {
		return "", invalid
	}
	if strings.ContainsAny(q.User+q.Payload, "\r\n\x00") {
		return "", invalid
	}
	b, err := json.Marshal(map[string]string{"username": q.User, "password": q.Payload, "serveraddress": server})
	if err != nil {
		return "", err
	}
	defer clear(b)
	return base64.URLEncoding.EncodeToString(b), nil
}

// Standalone templates are decoded before invoking Compose, which can otherwise
// resolve files and additional projects even during a configuration preview.
func standalone(doc string) bool {
	d := yaml.NewDecoder(strings.NewReader(doc))
	var root, extra yaml.Node
	if d.Decode(&root) != nil || d.Decode(&extra) != io.EOF || len(root.Content) != 1 || root.Content[0].Kind != yaml.MappingNode {
		return false
	}
	return selfContained(&root, 0)
}

func selfContained(n *yaml.Node, depth int) bool {
	if depth > 64 || n.Kind == yaml.AliasNode || n.Style&yaml.TaggedStyle != 0 {
		return false
	}
	for i, c := range n.Content {
		if n.Kind == yaml.MappingNode && i%2 == 0 {
			if c.Kind != yaml.ScalarNode || c.ShortTag() != "!!str" {
				return false
			}
			switch c.Value {
			case "include", "extends", "env_file", "label_file", "build", "configs", "secrets", "credential_spec", "provider", "develop", "post_start", "pre_stop", "driver_opts", "use_api_socket", "volumes_from", "models", "gpus", "device_cgroup_rules", "runtime", "security_opt_file":
				return false
			}
		}
		if !selfContained(c, depth+1) {
			return false
		}
	}
	return true
}

func stackArgs(q request) ([]string, error) {
	if !projectName.MatchString(q.Target) || q.Payload == "" || len(q.Payload) > 256<<10 || !standalone(q.Payload) {
		return nil, invalid
	}
	args := []string{"compose", "--ansi", "never", "--project-name", q.Target, "--file", "-"}
	switch q.Op {
	case "composeReview":
		return append(args, "config", "--format", "json"), nil
	case "composeRender":
		return append(args, "config", "--no-interpolate", "--no-normalize", "--no-path-resolution", "--no-env-resolution", "--format", "json"), nil
	case "composeApply":
		if q.Key != "missing" && q.Key != "never" && q.Key != "always" {
			return nil, invalid
		}
		return append(args, "up", "--detach", "--no-build", "--pull", q.Key, "--wait", "--wait-timeout", "60"), nil
	}
	return nil, invalid
}

type port struct {
	IP, Type                string
	PublicPort, PrivatePort int
}
type running struct {
	ID, Image, State, Status string
	Names                    []string
	Labels                   map[string]string
	Ports                    []port
}

func (e *engine) apps() ([]item, error) {
	var rows []running
	if err := e.get("/containers/json?all=1", &rows); err != nil {
		return nil, err
	}
	out := make([]item, 0, len(rows))
	for _, r := range rows {
		if !objectID.MatchString(r.ID) {
			continue
		}
		name := r.ID[:12]
		if len(r.Names) > 0 {
			name = strings.TrimPrefix(r.Names[0], "/")
		}
		// Only specific Compose labels are public. Never return environment or arbitrary labels.
		data, err := json.Marshal(attributes{
			"project": r.Labels["com.docker.compose.project"],
			"service": r.Labels["com.docker.compose.service"],
			"ports":   r.Ports, "status": r.Status,
		})
		if err != nil {
			return nil, err
		}
		out = append(out, item{Key: r.ID, Name: name, Info: r.Image, Kind: r.State, Body: data})
	}
	return out, nil
}
