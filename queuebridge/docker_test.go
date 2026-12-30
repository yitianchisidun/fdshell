package main

import "testing"

func TestTimelineLogOptions(t *testing.T) {
	t.Parallel()
	const path = "/logs?stdout=1&stderr=1&tail=200"
	for _, tc := range []struct {
		name  string
		input request
		want  string
	}{
		{name: "ordinary", input: request{Timestamp: 42}, want: path},
		{name: "all", input: request{Key: "timeline"}, want: path + "&timestamps=1"},
		{name: "since", input: request{Key: "timeline", Timestamp: 42}, want: path + "&timestamps=1&since=42"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if got := containerLogPath(tc.input); got != tc.want {
				t.Errorf("got %s, want %s", got, tc.want)
			}
		})
	}
}
