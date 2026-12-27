package main

import "fmt"

// Committed offsets and the high watermark are separate samples. A reset or
// truncation can leave them out of order. Never advertise a negative backlog.
func lagItem(name, broker string, partition int, committed, end int64) item {
	label, lag := "—", "—"
	if committed >= 0 {
		label = fmt.Sprint(committed)
		if committed <= end {
			lag = fmt.Sprint(end - committed)
		}
	}
	return item{
		Name:      name,
		Partition: partition,
		Key:       broker,
		Metrics:   &metrics{Committed: &committed, End: &end},
		Info:      label + " / " + fmt.Sprint(end) + "  ·  lag " + lag,
	}
}
