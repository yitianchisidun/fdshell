package main

import (
	"encoding/json"
	"github.com/IBM/sarama"
	"reflect"
	"testing"
)

func TestKafkaRecord(t *testing.T) {
	fields := &kafkaFields{Key: []byte{}, Headers: []kafkaHeader{{Name: []byte("x"), Value: nil}, {Name: []byte("x"), Value: []byte{}}, {Name: []byte("x"), Value: []byte{255}}}}
	q := request{Driver: "kafka", Target: "test", Limit: 1, Op: "publish", Writable: true, Payload: "/wA=", Binary: true, Kafka: fields}
	if !q.valid() {
		t.Fatal("valid record rejected")
	}
	b, err := json.Marshal(q)
	if err != nil {
		t.Fatal(err)
	}
	var decoded request
	if err = json.Unmarshal(b, &decoded); err != nil {
		t.Fatal(err)
	}
	msg, record, err := decoded.kafkaMessage()
	if err != nil || msg.Key == nil || !reflect.DeepEqual(record.Body, []byte{255, 0}) {
		t.Fatal("altered key or value")
	}
	got, err := readKafkaFields(&sarama.ConsumerMessage{Key: record.Kafka.Key, Headers: []*sarama.RecordHeader{&msg.Headers[0], &msg.Headers[1], &msg.Headers[2]}})
	if err != nil || !reflect.DeepEqual(got, fields) {
		t.Fatal("lost header order, null or empty bytes")
	}
	for name, change := range map[string]func(*request){
		"bad payload":      func(r *request) { r.Payload = "!!" },
		"read only":        func(r *request) { r.Writable = false },
		"read":             func(r *request) { r.Op = "read" },
		"duplicate key":    func(r *request) { r.Key = "a" },
		"other broker":     func(r *request) { r.Driver = "rocketmq" },
		"too many headers": func(r *request) { r.Kafka = &kafkaFields{Headers: make([]kafkaHeader, 1025)} },
	} {
		t.Run(name, func(t *testing.T) {
			r := q
			change(&r)
			if r.valid() {
				t.Fatal("unexpected acceptance")
			}
		})
	}
}
