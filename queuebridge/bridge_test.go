package main

import (
	"context"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/IBM/sarama"
)

func TestDeniedWithoutNetwork(t *testing.T) {
	for _, op := range []string{"ack", "requeue", "declare", "exchange", "bind", "create", "publish", "unknown"} {
		for _, driver := range []string{"kafka", "rocketmq", "rabbitmq"} {
			q := request{Driver: driver, Op: op, Limit: 2, Target: "events", Payload: "hello", Partition: 1, Exchange: "ex"}
			if q.valid() {
				t.Fatalf("permitted %s on %s", op, driver)
			}
		}
	}
	r := execute(strings.NewReader("{\"op\":\"probe\",\"password\":\"sentinel\",\"unknown\":1}"), nil)
	if r.Error != "input" {
		t.Fatal(r.Error)
	}
}
func TestRabbitRoutingBounds(t *testing.T) {
	r := request{Driver: "rabbitmq", Op: "publish", Limit: 1, Writable: true, Payload: "hello"}
	if r.valid() {
		t.Fatal("empty default queue")
	}
	r.Exchange = "broadcast"
	if !r.valid() {
		t.Fatal("named exchange with empty routing key")
	}
	r.Target = strings.Repeat("消", 85)
	if !r.valid() {
		t.Fatal("255-byte routing key")
	}
	r.Target += "X"
	if r.valid() {
		t.Fatal("oversized routing key")
	}
	r.Target, r.Exchange = "queue", r.Target
	if r.valid() {
		t.Fatal("oversized exchange")
	}
}

func TestManagement(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		user, pass, ok := r.BasicAuth()
		if !ok || user != "test" || pass != "secret" || r.URL.EscapedPath() != "/api/queues/%2F" ||
			r.URL.Query().Get("columns") != "name,type,messages,consumers,messages_ready,messages_unacknowledged" {
			t.Error("unexpected path or identity")
			w.WriteHeader(401)
			return
		}
		io.WriteString(w, "[{\"name\":\"jobs\",\"messages\":29,\"consumers\":2,\"messages_ready\":27,\"messages_unacknowledged\":2}]")
	}))
	defer server.Close()
	a := server.Listener.Addr().String()
	_, port, _ := net.SplitHostPort(a)
	n, _ := strconv.Atoi(port)
	q := request{Address: a, Driver: "rabbitmq", User: "test", Password: "secret", Management: uint16(n), Op: "list", Limit: 20}
	rows, err := run(t.Context(), q)
	if err != nil || len(rows) != 1 || rows[0].Name != "jobs" || !strings.Contains(rows[0].Info, "29") || rows[0].Metrics == nil || *rows[0].Metrics.Ready != 27 || *rows[0].Metrics.Unacked != 2 || *rows[0].Metrics.Consumers != 2 {
		t.Fatal(rows, err)
	}
}
func TestExchangeIdentity(t *testing.T) {
	t.Parallel()
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Query().Get("columns") != "name,type" {
			t.Error("unexpected exchange projection")
		}
		io.WriteString(w, `[{"name":"","type":"direct"},{"name":"(default)","type":"topic"}]`)
	}))
	defer server.Close()
	addr := server.Listener.Addr()
	q := request{
		Address: addr.String(), Driver: "rabbitmq", Op: "exchanges",
		Management: uint16(addr.(*net.TCPAddr).Port), Limit: 1,
	}
	rows, err := run(t.Context(), q)
	if err != nil || len(rows) != 2 || rows[0].Name != "" || rows[1].Name != "(default)" {
		t.Fatal(rows, err)
	}
}

func TestKafka(t *testing.T) {
	b := sarama.NewMockBroker(t, 1)
	defer b.Close()
	b.SetHandlerByMap(map[string]sarama.MockResponse{
		"ApiVersionsRequest":  sarama.NewMockApiVersionsResponse(t),
		"MetadataRequest":     sarama.NewMockMetadataResponse(t).SetBroker(b.Addr(), 1).SetController(1).SetLeader("events", 0, 1),
		"OffsetRequest":       sarama.NewMockOffsetResponse(t).SetOffset("events", 0, sarama.OffsetOldest, 0).SetOffset("events", 0, sarama.OffsetNewest, 2),
		"FetchRequest":        sarama.NewMockFetchResponse(t, 1).SetMessage("events", 0, 1, sarama.StringEncoder("hello")).SetHighWaterMark("events", 0, 2),
		"CreateTopicsRequest": sarama.NewMockCreateTopicsResponse(t),
		"ProduceRequest":      sarama.NewMockProduceResponse(t).SetError("events", 0, sarama.ErrNoError),
	})
	ctx, cancel := context.WithTimeout(t.Context(), 12*time.Second)
	defer cancel()
	for _, op := range []string{"probe", "list", "brokers", "detail", "read", "publish"} {
		q := request{Driver: "kafka", Address: b.Addr(), Op: op, Target: "events", Limit: 1, Offset: -1, Payload: "hello", Writable: true}
		items, err := run(ctx, q)
		if err != nil || op != "probe" && len(items) != 1 {
			t.Fatalf("%s %v %v", op, items, err)
		}
		if op == "detail" && items[0].Name == "P0" && (items[0].Metrics == nil || *items[0].Metrics.Start != 0 || *items[0].Metrics.End != 2) {
			t.Fatal(items)
		}
		if op == "read" && string(items[0].Body) != "hello" {
			t.Fatal(items)
		}
	}
	q := request{Driver: "kafka", Address: b.Addr(), Op: "create", Target: "sample", Limit: 1, Partition: 2, Writable: true}
	if _, err := run(ctx, q); err != nil {
		t.Fatalf("create with a cold metadata cache: %v", err)
	}
	for _, r := range b.History() {
		if strings.Contains(fmt.Sprintf("%T", r.Request), "Commit") {
			t.Fatal("offset committed")
		}
	}
}
func TestScopedRocketProbe(t *testing.T) {
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	addr := listener.Addr().String()
	done := make(chan error, 1)
	go func() {
		c, e := listener.Accept()
		if e == nil {
			defer c.Close()
			e = serveRocket(c, addr, 105)
		}
		done <- e
	}()
	ctx, cancel := context.WithTimeout(t.Context(), time.Second*3)
	defer cancel()
	q := request{Driver: "rocketmq", Op: "list", Namespace: "tenant", Topic: "orders", Limit: 1, Address: addr}
	rows, err := run(ctx, q)
	if err != nil || len(rows) != 1 || rows[0].Name != "orders" {
		t.Fatal("scoped route", err)
	}
	if err = <-done; err != nil {
		t.Fatal(err)
	}
}
func TestRocket(t *testing.T) {
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	addr := listener.Addr().String()
	done := make(chan error, 1)
	go func() {
		for _, code := range []int{206, 105, 105, 29, 11, 105, 10, 105, 30, 14} {
			c, err := listener.Accept()
			if err != nil {
				done <- err
				return
			}
			err = serveRocket(c, addr, code)
			c.Close()
			if err != nil {
				done <- err
				return
			}
		}
		done <- nil
	}()
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	for _, op := range []string{"list", "detail", "read", "publish", "lag"} {
		items, err := run(ctx, request{Driver: "rocketmq", Timestamp: 1234, Key: map[string]string{"lag": "consumer"}[op], Op: op, Target: "events", Address: addr, Limit: 1, Payload: "hello", Writable: true})
		if err != nil || len(items) != 1 {
			t.Fatal(op, items, err)
		}
		if op == "lag" && (items[0].Metrics == nil || *items[0].Metrics.Committed != 5 || *items[0].Metrics.End != 5) {
			t.Fatal(items)
		}
		if op == "read" && string(items[0].Body) != "hello" {
			t.Fatal(items)
		}
	}
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	if _, err := decodeRecords(make([]byte, 100), request{Limit: 1}); err == nil {
		t.Fatal("accepted bad record")
	}
}
func TestRocketConsumerOffset(t *testing.T) {
	t.Run("deadline", func(t *testing.T) {
		ctx, cancel := context.WithDeadline(t.Context(), time.Now().Add(-time.Second))
		defer cancel()
		_, _, err := (request{}).remote(ctx, "127.0.0.1:0", 14, fields{"setZeroIfNotFound": "false"}, nil)
		if !errors.Is(err, context.DeadlineExceeded) {
			t.Fatal(err)
		}
	})
	for _, tc := range []struct {
		name  string
		code  int
		reply command
		want  string
		err   error
	}{
		{"uncommitted", 14, command{Code: 22, Flag: 1, Opaque: 1}, "— / 5  ·  lag —", nil},
		{"zero", 14, command{Flag: 1, Opaque: 1, Ext: fields{"offset": "0"}}, "0 / 5  ·  lag 5", nil},
		{"denied", 14, command{Code: 16, Flag: 1, Opaque: 1}, "", errDenied},
		{"missing group", 14, command{Code: 26, Flag: 1, Opaque: 1}, "", errBroker},
		{"wrong request", 30, command{Code: 22, Flag: 1, Opaque: 1}, "", errBroker},
		{"wrong correlation", 14, command{Code: 22, Flag: 1, Opaque: 2}, "", errBroker},
		{"wrong flag", 14, command{Code: 22, Opaque: 1}, "", errBroker},
		{"conflicting offset", 14, command{Code: 22, Flag: 1, Opaque: 1, Ext: fields{"offset": "0"}}, "", errBroker},
		{"empty success", 14, command{Flag: 1, Opaque: 1}, "", errBroker},
		{"invalid offset", 14, command{Flag: 1, Opaque: 1, Ext: fields{"offset": "-1"}}, "", errBroker},
	} {
		t.Run(tc.name, func(t *testing.T) {
			listener, err := net.Listen("tcp", "127.0.0.1:0")
			if err != nil {
				t.Fatal(err)
			}
			defer listener.Close()
			addr := listener.Addr().String()
			done := make(chan error, 1)
			go func() {
				for _, code := range []int{105, 30, 14} {
					c, err := listener.Accept()
					if err != nil {
						done <- err
						return
					}
					if code == tc.code {
						defer c.Close()
						done <- serveRocketReply(c, addr, code, tc.reply)
						return
					}
					err = serveRocket(c, addr, code)
					c.Close()
					if err != nil {
						done <- err
						return
					}
				}
			}()
			ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
			defer cancel()
			q := request{Driver: "rocketmq", Op: "lag", Address: addr, Target: "events", Key: "consumer", Limit: 1}
			rows, err := run(ctx, q)
			if !errors.Is(err, tc.err) {
				t.Fatalf("got %v, want %v", err, tc.err)
			}
			select {
			case err := <-done:
				if err != nil {
					t.Fatal(err)
				}
			case <-ctx.Done():
				t.Fatal(ctx.Err())
			}
			if tc.err == nil {
				want := int64(0)
				if tc.reply.Code == 22 {
					want = -1
				}
				if len(rows) != 1 || rows[0].Info != tc.want || rows[0].Metrics == nil || *rows[0].Metrics.Committed != want || *rows[0].Metrics.End != 5 {
					t.Fatal(rows)
				}
			}
		})
	}
}

func serveRocket(c net.Conn, addr string, code int) error {
	return serveRocketReply(c, addr, code, command{Flag: 1, Opaque: 1, Ext: fields{"queueOffset": "23", "offset": "5"}})
}

func serveRocketReply(c net.Conn, addr string, code int, reply command) error {
	var size uint32
	if err := binary.Read(c, binary.BigEndian, &size); err != nil {
		return err
	}
	frame := make([]byte, size)
	if _, err := io.ReadFull(c, frame); err != nil {
		return err
	}
	var cmd command
	end := 4 + binary.BigEndian.Uint32(frame)
	if err := json.Unmarshal(frame[4:end], &cmd); err != nil {
		return err
	}
	if cmd.Code != code {
		return invalid
	}
	var data []byte
	switch code {
	case 14:
		if cmd.Ext["setZeroIfNotFound"] != "false" || cmd.Ext["consumerGroup"] != "consumer" {
			return invalid
		}
	case 206:
		data = []byte("{\"topicList\":[\"events\"]}")
	case 105:
		if cmd.Ext["topic"] != "events" && cmd.Ext["topic"] != "tenant%orders" {
			return invalid
		}
		data = []byte(fmt.Sprintf("{\"brokerDatas\":[{\"brokerName\":\"a\",\"brokerAddrs\":{\"0\":%q}}],\"queueDatas\":[{\"brokerName\":\"a\",\"readQueueNums\":1,\"writeQueueNums\":1}]}", addr))
	case 11:
		if cmd.Ext["sysFlag"] != "4" {
			return invalid
		}
		data = make([]byte, 88)
		binary.BigEndian.PutUint32(data[4:], 0xDAA320A7)
		binary.BigEndian.PutUint32(data[84:], 5)
		data = append(data, []byte("hello\x06events\x00\x00")...)
		binary.BigEndian.PutUint32(data, uint32(len(data)))
	case 10:
		if string(frame[end:]) != "hello" {
			return invalid
		}
	}
	h, err := json.Marshal(reply)
	if err != nil {
		return err
	}
	buf := binary.BigEndian.AppendUint32(nil, uint32(len(h)+len(data)+4))
	buf = binary.BigEndian.AppendUint32(buf, uint32(len(h)))
	_, err = c.Write(append(append(buf, h...), data...))
	return err
}
