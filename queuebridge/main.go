// Command queuebridge handles one bounded request. It never opens a listener.
package main

import (
	"context"
	"crypto/tls"
	"encoding/json"
	"errors"
	"io"
	"net"
	"os"
	"strings"
	"time"
	"unicode/utf8"
)

type request struct {
	Relay                                            *engineRelay
	AckLimit                                         int `json:"ack_limit"`
	Kafka                                            *kafkaFields
	Binary                                           bool
	Proxy                                            bool
	Local, Tools                                     string
	Network, Volume, Mount, Restart                  string
	Namespace, Topic                                 string
	Timestamp                                        int64
	Driver, Address, User, Password, Database        string
	TLS, Writable                                    bool
	Op, Target, Broker, Key, Tags, Exchange, Payload string
	Partition, Limit                                 int
	Offset                                           int64
	Management                                       uint16
}
type metrics struct {
	Start, End, Committed     *int64
	Ready, Unacked, Consumers *int64
}
type item struct {
	Kafka                 *kafkaFields `json:",omitempty"`
	Metrics               *metrics     `json:",omitempty"`
	Name, Info, Kind, Key string
	Partition             int
	Offset                int64
	Body                  []byte
	Time                  int64
}
type result struct {
	Hub   *hubPage `json:",omitempty"`
	Items []item
	Error string
}

var invalid = errors.New("invalid request")
var errTLS = errors.New("tls handshake failed")
var errConnection = errors.New("connection failed")

// Only classify typed causes. A peer, proxy or VPN can close a perfectly
// valid TLS connection. EOF alone says nothing about trust or credentials.
func connectionError(err error) string {
	var cert *tls.CertificateVerificationError
	var record tls.RecordHeaderError
	var network net.Error
	switch {
	case errors.Is(err, errTLS), errors.As(err, &cert), errors.As(err, &record):
		return "tls"
	case errors.Is(err, context.DeadlineExceeded):
		return "timeout"
	case errors.As(err, &network):
		if network.Timeout() {
			return "timeout"
		}
		return "connection"
	case errors.Is(err, errConnection), errors.Is(err, io.EOF), errors.Is(err, io.ErrUnexpectedEOF):
		return "connection"
	}
	return "broker"
}

func (q request) config() *tls.Config {
	host, _, _ := net.SplitHostPort(q.Address)
	return &tls.Config{MinVersion: tls.VersionTLS12, ServerName: host}
}
func (q request) valid() bool {
	if q.Limit < 1 || q.Limit > 100 || q.Timestamp < 0 || q.Partition > 2147483647 || q.Partition < 0 || q.Offset < -1 || !q.validRecord() {
		return false
	}
	for _, s := range []string{q.Target, q.Broker, q.Key, q.Tags, q.Exchange} {
		if len(s) > 512 || strings.ContainsAny(s, "\x00\x01\x02\r\n") {
			return false
		}
	}
	if q.Driver == "kafka" && (q.Op == "publish" || q.Op == "create") {
		switch q.Target {
		case "__consumer_offsets", "__transaction_state", "__share_group_state", "__cluster_metadata":
			return false
		}
	}
	if q.Driver != "rocketmq" && (q.Proxy || q.Namespace != "" || q.Topic != "") {
		return false
	}
	// AMQP queue, exchange and routing key fields are shortstr (octets, not runes).
	if q.Driver == "rabbitmq" && (len(q.Target) > 255 || len(q.Exchange) > 255 || len(q.Key) > 255) {
		return false
	}
	if q.Driver == "rocketmq" {
		if q.Proxy && q.Topic == "" || (q.User == "") != (q.Password == "") {
			return false
		}
		for _, v := range []string{q.Namespace, q.Topic} {
			if len(v) > 127 || strings.ContainsAny(v, "\x00\r\n %/\\") {
				return false
			}
		}
		if q.Op == "publish" && (q.Tags == "*" || strings.Contains(q.Tags, "||")) {
			return false
		}
	}
	switch q.Op {
	case "list", "probe":
		return true
	case "groups", "brokers":
		return q.Driver == "kafka"
	case "exchanges", "bindings":
		return q.Driver == "rabbitmq"
	case "requeue", "ack":
		return q.Writable && q.Driver == "rabbitmq" && q.Target != ""
	case "read", "detail":
		return q.Driver != "rabbitmq" && q.Target != ""
	case "publish":
		// A named exchange can route an empty key, e.g. a fanout broadcast.
		route := q.Target != "" || (q.Driver == "rabbitmq" && strings.TrimSpace(q.Exchange) != "")
		return q.Writable && route && strings.TrimSpace(q.Payload) != ""
	case "lag":
		return (q.Driver == "kafka" || q.Driver == "rocketmq") && q.Target != "" && q.Key != ""
	case "exchange":
		return q.Writable && q.Driver == "rabbitmq" && q.Target != "" && (q.Key == "direct" || q.Key == "topic" || q.Key == "fanout" || q.Key == "headers")
	case "declare", "bind":
		return q.Writable && q.Driver == "rabbitmq" && q.Target != "" && (q.Op != "bind" || q.Exchange != "")
	case "create":
		return q.Writable && q.Driver == "kafka" && q.Target != "" && q.Partition > 0 && q.Partition <= 256
	}
	return false
}
func run(ctx context.Context, q request) ([]item, error) {
	if q.Driver == "docker" {
		return docker(ctx, q)
	}
	if !q.valid() {
		return nil, invalid
	}
	switch q.Driver {
	case "kafka":
		return kafka(ctx, q)
	case "rocketmq":
		return rocketRequest(ctx, q)
	case "rabbitmq":
		return rabbit(ctx, q)
	}
	return nil, invalid
}
func execute(in io.Reader, progress io.Writer) (out result) {
	defer func() {
		if recover() != nil {
			out = result{Error: "protocol"}
		}
	}()
	var q request
	dec := json.NewDecoder(io.LimitReader(in, 8<<20))
	dec.DisallowUnknownFields()
	if dec.Decode(&q) != nil {
		return result{Error: "input"}
	}
	if q.Driver == "dm-runtime" {
		return dmRuntime(q)
	}
	if q.Driver == "release" {
		if q.Op != "download-progress" {
			return publicRelease(q, nil)
		}
		q.Op = "download"
		return publicRelease(q, progress)
	}
	if q.Driver == "public-compose" {
		return publicFile(q)
	}
	if q.Driver == "hub" {
		return discover(q)
	}
	timeout := 9 * time.Second
	if q.Driver == "docker" {
		timeout = 40 * time.Second
		if q.Tools != "" || q.Op == "pull" {
			timeout = 5 * time.Minute
		}
	}
	ctx, cancel := context.WithTimeout(context.Background(), timeout)
	defer cancel()
	items, err := run(ctx, q)
	if err != nil {
		var code string
		switch {
		case errors.Is(err, errTool):
			code = "tool"
		case errors.Is(err, errLocal):
			code = "local"
		case errors.Is(err, errMissing):
			code = "missing"
		case errors.Is(err, errBusy):
			code = "conflict"
		case errors.Is(err, errUnsupported):
			code = "unsupported"
		case errors.Is(err, errDenied):
			code = "denied"
		case errors.Is(err, invalid):
			code = "input"
		case errors.Is(err, errManagement):
			code = "management"
		case errors.Is(err, errRouting):
			code = "routing"
		case errors.Is(err, errSize):
			code = "size"
		default:
			code = connectionError(err)
		}
		return result{Error: code}
	}
	if len(items) > 20000 {
		return result{Error: "size"}
	}
	n := 0
	for _, v := range items {
		if !utf8.ValidString(v.Name) {
			return result{Error: "encoding"}
		}
		n += v.Kafka.size() + len(v.Body) + len(v.Name) + len(v.Key) + len(v.Info)
		if n > 4<<20 {
			return result{Error: "size"}
		}
	}
	if items == nil {
		items = []item{}
	}
	return result{Items: items}
}

var errSize = errors.New("size")

func main() {
	// Keep SDK diagnostics (which may contain endpoint details) off the reply stream.
	out := os.Stdout
	os.Stdout = os.Stderr
	// The updater has its own two-phase pipe. It is never a protocol request.
	if len(os.Args) == 2 && os.Args[1] == "-install" {
		installUpdate(os.Stdin, out)
		return
	}
	if len(os.Args) == 2 && os.Args[1] == "-tty" {
		if err := console(os.Stdin, out); err != nil {
			os.Exit(1)
		}
		return
	}
	data, err := json.Marshal(execute(os.Stdin, out))
	if err != nil || len(data) > 8<<20 {
		data = []byte("{\"Error\":\"size\"}")
	}
	_, _ = out.Write(data)
}
