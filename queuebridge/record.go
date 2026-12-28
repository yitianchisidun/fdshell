package main

import (
	"bytes"
	"encoding/base64"
	"github.com/IBM/sarama"
	"strings"
	"unicode/utf8"
)

// Byte slices have distinct JSON encodings for null and empty data. Kafka
// headers are ordered, and a name may occur more than once.
type kafkaHeader struct{ Name, Value []byte }
type kafkaFields struct {
	Key     []byte
	Headers []kafkaHeader
}

func (f *kafkaFields) size() int {
	if f == nil {
		return 0
	}
	n := len(f.Key)
	for _, h := range f.Headers {
		n += len(h.Name) + len(h.Value) + 32
	}
	return n
}

func displayKey(key []byte) string {
	if !utf8.Valid(key) || len(key) > 512 || bytes.ContainsAny(key, "\x00\r\n") {
		return ""
	}
	return string(key)
}

func (q request) validRecord() bool {
	if q.Kafka == nil {
		return !q.Binary && len(q.Payload) <= 1<<20
	}
	if q.Driver != "kafka" || q.Op != "publish" || q.Key != "" || len(q.Kafka.Headers) > 1024 || q.Kafka.size() > 1<<20 {
		return false
	}
	for _, h := range q.Kafka.Headers {
		if h.Name == nil || !utf8.Valid(h.Name) {
			return false
		}
	}
	if !q.Binary {
		return len(q.Payload) <= 1<<20
	}
	if len(q.Payload) > base64.StdEncoding.EncodedLen(1<<20) || strings.ContainsAny(q.Payload, "\r\n") {
		return false
	}
	b, err := base64.StdEncoding.Strict().DecodeString(q.Payload)
	return err == nil && len(b) > 0 && len(b) <= 1<<20 && len(bytes.TrimSpace(b)) > 0
}

func (q request) kafkaMessage() (*sarama.ProducerMessage, item, error) {
	body := []byte(q.Payload)
	if q.Binary {
		var err error
		body, err = base64.StdEncoding.Strict().DecodeString(q.Payload)
		if err != nil {
			return nil, item{}, err
		}
	}
	fields := q.Kafka
	if fields == nil {
		fields = &kafkaFields{Headers: []kafkaHeader{}}
		if q.Key != "" {
			fields.Key = []byte(q.Key)
		}
	}
	msg := &sarama.ProducerMessage{Topic: q.Target, Partition: int32(q.Partition), Value: sarama.ByteEncoder(body)}
	if fields.Key != nil {
		msg.Key = sarama.ByteEncoder(fields.Key)
	}
	for _, h := range fields.Headers {
		msg.Headers = append(msg.Headers, sarama.RecordHeader{Key: h.Name, Value: h.Value})
	}
	return msg, item{Name: q.Target, Key: displayKey(fields.Key), Body: body, Kafka: fields}, nil
}

func readKafkaFields(m *sarama.ConsumerMessage) (*kafkaFields, error) {
	if len(m.Headers) > 1024 {
		return nil, errSize
	}
	f := &kafkaFields{Key: m.Key, Headers: make([]kafkaHeader, 0, len(m.Headers))}
	for _, h := range m.Headers {
		f.Headers = append(f.Headers, kafkaHeader{Name: h.Key, Value: h.Value})
	}
	return f, nil
}
