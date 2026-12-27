package main

import (
	"bytes"
	"encoding/binary"
	"encoding/json"
	"strings"
	"testing"
)

func TestHubBoundaries(t *testing.T) {
	for _, s := range []string{"../a", "group/../name", "app?param=1", "foo@bar", "example.com:5000/test", "/nginx", "nginx:tag"} {
		if _, err := hubURL(request{Op: "tags", Target: s, Partition: 1}); err == nil {
			t.Errorf("unexpected Hub input %q", s)
		}
	}
	url, err := hubURL(request{Op: "tags", Target: "nginx", Partition: 2, Key: "alpine"})
	if err != nil || !strings.HasPrefix(url, hubEndpoint+"namespaces/library/repositories/nginx/tags?") || !strings.Contains(url, "page=2") || !strings.Contains(url, "name=alpine") {
		t.Fatal(url, err)
	}
	r, err := readCatalog(strings.NewReader(`{"count":3,"results":[{"name":"good","digest":"bad","images":[{"architecture":"unknown","os":"unknown"},{"os":"linux","architecture":"arm64","size":1048576}]},{"name":"invalid:tag"},{"name":"../bad"}]}`), "tags")
	if err != nil || len(r.Entries) != 1 || r.Entries[0].Digest != "" || strings.Join(r.Entries[0].Platforms, ",") != "linux/arm64  1.0 MiB" {
		t.Fatal(r, err)
	}
}
func TestConsoleRejectsInvalidFrames(t *testing.T) {
	for _, q := range []request{
		{Driver: "docker", Op: "shell", Key: "sh", Target: strings.Repeat("a", 64)},
		{Driver: "docker", Op: "shell", Key: "sh", Target: "a/b", Writable: true},
		{Driver: "docker", Op: "shell", Key: "sh\n", Target: strings.Repeat("b", 64), Writable: true},
	} {
		var input, output bytes.Buffer
		payload, err := json.Marshal(q)
		if err != nil {
			t.Fatal(err)
		}
		if err = binary.Write(&input, binary.BigEndian, uint32(len(payload))); err != nil {
			t.Fatal(err)
		}
		input.Write(payload)
		if console(&input, &output) != invalid || output.Len() != 0 {
			t.Fatal("accepted invalid terminal")
		}
	}
}
