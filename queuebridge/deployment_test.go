package main

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestRunContainerReceipt(t *testing.T) {
	t.Parallel()
	id := strings.Repeat("a", 64)
	for _, tc := range []struct {
		name   string
		status int
	}{
		{name: "started", status: http.StatusNoContent},
		{name: "start failed", status: http.StatusConflict},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Parallel()
			mux := http.NewServeMux()
			mux.HandleFunc("POST /containers/create", func(w http.ResponseWriter, r *http.Request) {
				if r.URL.Query().Get("name") != "demo" {
					t.Error("wrong container name")
				}
				var config struct {
					HostConfig struct{ SecurityOpt []string }
				}
				if err := json.NewDecoder(r.Body).Decode(&config); err != nil {
					t.Error(err)
				}
				opts := config.HostConfig.SecurityOpt
				if len(opts) != 1 || opts[0] != "no-new-privileges=true" {
					t.Error("invalid privilege protection")
				}
				w.WriteHeader(http.StatusCreated)
				if err := json.NewEncoder(w).Encode(attributes{"Id": id}); err != nil {
					t.Error(err)
				}
			})
			mux.HandleFunc("POST /containers/"+id+"/start", func(w http.ResponseWriter, _ *http.Request) {
				w.WriteHeader(tc.status)
			})
			server := httptest.NewServer(mux)
			t.Cleanup(server.Close)
			e := engine{ctx: t.Context(), base: server.URL, client: server.Client()}
			rows, err := e.create(request{Op: "run", Target: "demo", Key: "lab/busybox"})
			if tc.status == http.StatusConflict {
				if err != errBusy || len(rows) != 0 {
					t.Fatal("failed start acknowledged", rows, err)
				}
				return
			}
			if err != nil || len(rows) != 1 {
				t.Fatal("missing receipt", err)
			}
			if rows[0].Key != id || rows[0].Name != "demo" {
				t.Fatal("wrong receipt", rows)
			}
		})
	}
}

func TestPrivatePullScope(t *testing.T) {
	q := request{Target: "registry.example.org:5000/demo:1", Key: "registry.example.org:5000", User: "test", Payload: "synthetic"}
	if val, err := registryHeader(q); err != nil || val == "" {
		t.Fatal("valid explicit registry")
	}
	for _, target := range []string{"redis", "org/redis", "registry.example.org/demo", "registry.example.org:5001/demo"} {
		t.Run(target, func(t *testing.T) {
			q.Target = target
			if _, err := registryHeader(q); err == nil {
				t.Fatal("credential scope")
			}
		})
	}
}

func TestStackArgs(t *testing.T) {
	q := request{Op: "composeApply", Target: "fdcheck", Payload: "services: {api: {image: nginx}}", Key: "missing"}
	args, err := stackArgs(q)
	if err != nil || !strings.Contains(strings.Join(args, " "), "--no-build --pull missing --wait") {
		t.Fatal("deploy flags")
	}
	for _, name := range []string{"--file", "..", "a/b", " A"} {
		t.Run(name, func(t *testing.T) {
			q.Target = name
			if _, err := stackArgs(q); err == nil {
				t.Fatal("accepted invalid name")
			}
		})
	}
	for _, doc := range []string{"include: a", "services: {a: {env_file: .env}}", "services: {a: {\"env_\\u0066ile\": .env}}", "a: 1\n---\ninclude: a", "a: &v {extends: b}\nb: *v", "volumes: {v: {driver_opts: {o: bind}}}"} {
		t.Run(doc, func(t *testing.T) {
			if standalone(doc) {
				t.Fatal("not standalone")
			}
		})
	}
}
func TestRejectExternalSource(t *testing.T) {
	for _, target := range []string{"http://127.0.0.1/test.yaml", "https://raw.githubusercontent.com.evil.invalid/o/r/compose.yaml", "https://raw.githubusercontent.com/o/r/../a.yml"} {
		t.Run(target, func(t *testing.T) {
			if publicFile(request{Target: target}).Error != "input" {
				t.Fatal("unexpected URL")
			}
		})
	}
}
