package main

import (
	"strings"
	"testing"
	"time"
)

func TestCLIInputs(t *testing.T) {
	id := strings.Repeat("b", 64)
	for _, q := range []request{
		{Op: "cpout", Target: id, Key: "/a/../b"},
		{Op: "cpout", Target: id, Key: "relative"},
		{Op: "cpout", Target: "latest", Key: "/test"},
		{Op: "push", Target: id, Key: "local"},
		{Op: "composeUp", Local: "demo.txt"},
		{Op: "composeRun", Local: "docker.yml"},
		{Op: "build", Key: "--load"},
	} {
		if _, err := arguments(q); err == nil {
			t.Errorf("allowed %q", q.Op)
		}
	}
	for _, s := range []string{"", "local.yaml", "//host/share/file", "D:/file:stream"} {
		if localPath(s) {
			t.Errorf("accepted %q", s)
		}
	}
	args, err := arguments(request{Op: "composeUp", Local: "D:/a b/compose.yaml"})
	if err != nil || strings.Join(args, " ") != "compose --ansi never --file D:/a b/compose.yaml up --detach --no-build --pull never" {
		t.Fatalf("unexpected deployment %q", args)
	}
}
func TestProtectedTopics(t *testing.T) {
	for _, target := range []string{"__consumer_offsets", "__transaction_state", "__share_group_state", "__cluster_metadata", "sample"} {
		q := request{Target: target, Driver: "kafka", Limit: 1, Partition: 1, Payload: "ok", Writable: true}
		for _, op := range []string{"create", "publish", "read"} {
			q.Op = op
			if q.valid() != (target == "sample" || op == "read") {
				t.Errorf("%s %s", op, target)
			}
		}
	}
}
func TestLocalEventTime(t *testing.T) {
	row := attributes{"time": int64(10), "FinishedAt": "0001-01-01T00:00:00Z"}
	displayTimes([]attributes{row})
	if row["time"] != time.Unix(10, 0).Local().Format("2006-01-02 15:04:05.000 -07:00") || row["FinishedAt"] != nil {
		t.Error("incorrect time")
	}
}
