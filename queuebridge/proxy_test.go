package main

import (
	"bytes"
	"context"
	"crypto/hmac"
	"crypto/sha1"
	"fmt"
	v2 "github.com/apache/rocketmq-clients/golang/v5/protocol/v2"
	"github.com/klauspost/compress/zstd"
	"github.com/pierrec/lz4/v4"
	"google.golang.org/grpc"
	"google.golang.org/grpc/metadata"
	"net"
	"strings"
	"testing"
	"time"
)

type labProxy struct {
	v2.UnimplementedMessagingServiceServer
}

func success() *v2.Status { return &v2.Status{Code: v2.Code_OK} }
func (labProxy) QueryRoute(ctx context.Context, r *v2.QueryRouteRequest) (*v2.QueryRouteResponse, error) {
	md, _ := metadata.FromIncomingContext(ctx)
	h := hmac.New(sha1.New, []byte("test"))
	h.Write([]byte(strings.Join(md.Get("x-mq-date-time"), "")))
	want := fmt.Sprintf("MQv2-HMAC-SHA1 Credential=app//Rocketmq, SignedHeaders=x-mq-date-time, Signature=%x", h.Sum(nil))
	if strings.Join(md.Get("authorization"), "") != want || strings.Join(md.Get("x-mq-namespace"), "") != "tenant" || r.Topic.ResourceNamespace != "tenant" || r.Topic.Name != "events" || r.Endpoints.Scheme != v2.AddressScheme_IPv4 {
		return &v2.QueryRouteResponse{Status: &v2.Status{Code: v2.Code_UNAUTHORIZED}}, nil
	}
	return &v2.QueryRouteResponse{Status: success(), MessageQueues: []*v2.MessageQueue{{Topic: r.Topic, Broker: &v2.Broker{Name: "B"}, Id: 2, Permission: v2.Permission_READ_WRITE}}}, nil
}
func (labProxy) SendMessage(_ context.Context, r *v2.SendMessageRequest) (*v2.SendMessageResponse, error) {
	m := r.Messages[0]
	if m.Topic.Name != "events" || m.SystemProperties.QueueId != 0 || m.SystemProperties.GetTag() != "blue" || m.SystemProperties.Keys[0] != "k" {
		return nil, invalid
	}
	st := success()
	if string(m.Body) != "hello" {
		st.Code = v2.Code_FORBIDDEN
	}
	return &v2.SendMessageResponse{Status: success(), Entries: []*v2.SendResultEntry{{Status: st, MessageId: "msg1", Offset: 12}}}, nil
}
func (labProxy) PullMessage(r *v2.PullMessageRequest, s grpc.ServerStreamingServer[v2.PullMessageResponse]) error {
	if r.Offset != 12 || r.Group.ResourceNamespace != "tenant" {
		return invalid
	}
	if e := s.Send(&v2.PullMessageResponse{Content: &v2.PullMessageResponse_Status{Status: success()}}); e != nil {
		return e
	}
	for _, tag := range []string{"red", "blue"} {
		message := &v2.Message{
			Topic:            r.MessageQueue.Topic,
			SystemProperties: &v2.SystemProperties{Keys: []string{"k"}, Tag: &tag, QueueOffset: &r.Offset},
			Body:             []byte("hello"),
		}
		if err := s.Send(&v2.PullMessageResponse{
			Content: &v2.PullMessageResponse_Message{Message: message},
		}); err != nil {
			return err
		}
	}
	return nil
}
func TestProxyV2(t *testing.T) {
	l, e := net.Listen("tcp", "127.0.0.1:0")
	if e != nil {
		t.Fatal(e)
	}
	srv := grpc.NewServer()
	v2.RegisterMessagingServiceServer(srv, labProxy{})
	go srv.Serve(l)
	defer srv.Stop()
	ctx, cancel := context.WithTimeout(context.Background(), 4*time.Second)
	defer cancel()
	q := request{Driver: "rocketmq", Address: l.Addr().String(), Proxy: true, Topic: "events", Target: "events", Namespace: "tenant", User: "app", Password: "test", Broker: "B", Partition: 2, Limit: 3, Writable: true, Tags: "blue", Key: "k", Payload: "hello", Offset: 12}
	for _, op := range []string{"probe", "list", "detail", "read", "publish"} {
		q.Op = op
		if op == "publish" {
			if _, e = run(ctx, q); e != invalid {
				t.Fatal("claimed manual proxy routing")
			}
			q.Broker = "auto"
			q.Partition = 0
		}
		rows, e := run(ctx, q)
		if e != nil || len(rows) != 1 {
			t.Fatalf("%s %v", op, e)
		}
		if (op == "read" || op == "publish") && (string(rows[0].Body) != "hello" || rows[0].Offset != 12) {
			t.Fatal("body or offset")
		}
	}
	q.Payload = "reject"
	if _, e = run(ctx, q); e != errDenied {
		t.Fatal("ignored entry status", e)
	}
	q.Op = "lag"
	q.Broker = "B"
	q.Partition = 2
	if _, e = run(ctx, q); e != errUnsupported {
		t.Fatal("unexpected fallback", e)
	}
	q.Password = "wrong"
	if _, e = run(ctx, q); e != errDenied {
		t.Fatal("ignored invalid ACL")
	}
	q.Topic = ""
	if q.valid() {
		t.Fatal("missing topic")
	}
}
func TestRocketCompression(t *testing.T) {
	var buf bytes.Buffer
	src := bytes.Repeat([]byte("event"), 100)
	for _, kind := range []uint32{1, 2} {
		buf.Reset()
		if kind == 1 {
			z := lz4.NewWriter(&buf)
			z.Write(src)
			z.Close()
		} else {
			z, e := zstd.NewWriter(&buf)
			if e != nil {
				t.Fatal(e)
			}
			z.Write(src)
			z.Close()
		}
		if got, e := decompress(buf.Bytes(), kind, len(src)); e != nil || !bytes.Equal(got, src) {
			t.Fatal(kind, e)
		}
		if _, e := decompress(buf.Bytes(), kind, len(src)-1); e != errSize {
			t.Fatal("unbounded")
		}
	}
}
