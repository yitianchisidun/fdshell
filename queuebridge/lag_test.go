package main

import "testing"

func TestLagSnapshot(t *testing.T) {
	for _, tc := range []struct {
		committed int64
		want      string
	}{
		{-1, "— / 8  ·  lag —"},
		{3, "3 / 8  ·  lag 5"},
		{8, "8 / 8  ·  lag 0"},
		{14, "14 / 8  ·  lag —"},
	} {
		v := lagItem(
			"Q2",
			"node",
			2,
			tc.committed,
			8,
		)
		if v.Info != tc.want || *v.Metrics.Committed != tc.committed || v.Key != "node" || v.Partition != 2 {
			t.Errorf("invalid snapshot %+v", v)
		}
	}
}

func TestExactTagFilter(t *testing.T) {
	for _, tc := range []struct {
		expr, tag string
		want      bool
	}{
		{"", "", true},
		{"*", "", true},
		{"Aa", "BB", false},
		{"Aa || BB", "BB", true},
		{"Aa || BB", "B", false},
		{"blue", "Blue", false},
	} {
		if matchesTag(tc.expr, tc.tag) != tc.want {
			t.Errorf("%q filtered incorrectly by %q", tc.tag, tc.expr)
		}
	}
}
