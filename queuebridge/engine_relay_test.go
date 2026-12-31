package main

import (
	"strings"
	"testing"
)

func TestEngineSshIsolation(t *testing.T) {
	t.Parallel()
	relay := &engineRelay{Name: strings.Repeat("1", 32), Ticket: strings.Repeat("a", 32), PID: 12}
	for _, tc := range []struct {
		name string
		q    request
		ok   bool
	}{
		{"local", request{Address: "localhost:2376"}, true},
		{"ssh", request{Address: "ssh", Relay: relay}, true},
		{"noTicket", request{Address: "ssh"}, false},
		{"noLocalFallback", request{Address: "localhost:2376", Relay: relay}, false},
		{"noMixedTLS", request{Address: "ssh", TLS: true, Relay: relay}, false},
		{"noLogin", request{Address: "ssh", Password: "secret", Relay: relay}, false},
		{"malformed", request{Address: "ssh", Relay: &engineRelay{Name: "other", Ticket: relay.Ticket, PID: 12}}, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Parallel()
			path, err := tc.q.enginePipe()
			if tc.ok != (err == nil) || (tc.ok && (strings.HasSuffix(path, "docker_engine") != (tc.q.Relay == nil))) {
				t.Fatalf("unexpected endpoint %q, err %v", path, err)
			}
		})
	}
}
