package main

import (
	"context"
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha1"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net"
	"slices"
	"strconv"
	"strings"
	"sync/atomic"
	"time"

	md "github.com/apache/rocketmq-clients/golang/v5/metadata"
	v2 "github.com/apache/rocketmq-clients/golang/v5/protocol/v2"
	"google.golang.org/grpc"
	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/credentials"
	"google.golang.org/grpc/credentials/insecure"
	"google.golang.org/grpc/metadata"
	"google.golang.org/grpc/status"
	"google.golang.org/protobuf/types/known/durationpb"
	"google.golang.org/protobuf/types/known/timestamppb"
)

var errUnsupported = errors.New("unsupported RPC")
var errDenied = errors.New("access denied")

// gRPC maps failed handshakes to Unavailable. Remember only a typed TLS
// failure from this call's own channel, never parse the remote status text.
type proxyTLS struct {
	credentials.TransportCredentials
	failed *atomic.Bool
}

func (p proxyTLS) Clone() credentials.TransportCredentials {
	return proxyTLS{p.TransportCredentials.Clone(), p.failed}
}

func (p proxyTLS) ClientHandshake(ctx context.Context, authority string, raw net.Conn) (net.Conn, credentials.AuthInfo, error) {
	conn, info, err := p.TransportCredentials.ClientHandshake(ctx, authority, raw)
	p.failed.Store(err != nil && connectionError(err) == "tls")
	return conn, info, err
}

func id() string {
	var b [16]byte
	rand.Read(b[:])
	return hex.EncodeToString(b[:])
}

// Match the Apache Go client's v2 metadata. A fresh timestamp and request ID per RPC.
type proxySession struct {
	v2.MessagingServiceClient
	ctx    context.Context
	q      request
	client string
}

func (s proxySession) signed() context.Context {
	now := time.Now().UTC().Format("20060102T150405Z")
	ctx := metadata.AppendToOutgoingContext(s.ctx, md.LanguageKey, md.LanguageValue, md.ProtocolKey, md.ProtocolValue, md.RequestID, id(), md.VersionKey, md.VersionValue, md.ClintID, s.client, md.NameSpace, s.q.Namespace, md.DateTime, now)
	if s.q.User == "" {
		return ctx
	}
	h := hmac.New(sha1.New, []byte(s.q.Password))
	io.WriteString(h, now)
	auth := fmt.Sprintf("%s Credential=%s//Rocketmq, SignedHeaders=%s, Signature=%x", md.EncryptHeader, s.q.User, md.DateTime, h.Sum(nil))
	return metadata.AppendToOutgoingContext(ctx, md.Authorization, auth)
}
func checked(st *v2.Status, err error) error {
	if err != nil {
		switch status.Code(err) {
		case codes.Unimplemented:
			return errUnsupported
		case codes.Unauthenticated, codes.PermissionDenied:
			return errDenied
		case codes.DeadlineExceeded:
			return context.DeadlineExceeded
		case codes.Unavailable:
			return errConnection
		}
		return err
	}
	switch st.GetCode() {
	case v2.Code_OK:
		return nil
	case v2.Code_NOT_IMPLEMENTED, v2.Code_UNSUPPORTED:
		return errUnsupported
	case v2.Code_UNAUTHORIZED, v2.Code_FORBIDDEN:
		return errDenied
	default:
		return errBroker
	}
}
func (s proxySession) resource(name string) *v2.Resource {
	return &v2.Resource{ResourceNamespace: s.q.Namespace, Name: name}
}
func proxy(ctx context.Context, q request) ([]item, error) {
	host, port, e := net.SplitHostPort(q.Address)
	if e != nil {
		return nil, invalid
	}
	n, e := strconv.ParseUint(port, 10, 16)
	if e != nil || n == 0 {
		return nil, invalid
	}
	cred := insecure.NewCredentials()
	var tlsFailed atomic.Bool
	if q.TLS {
		cred = proxyTLS{credentials.NewTLS(q.config()), &tlsFailed}
	}
	conn, e := grpc.NewClient("passthrough:///"+q.Address, grpc.WithTransportCredentials(cred), grpc.WithDisableRetry(), grpc.WithDisableServiceConfig())
	if e != nil {
		return nil, e
	}
	defer conn.Close()
	s := proxySession{v2.NewMessagingServiceClient(conn), ctx, q, "fdshell-" + id()}
	scheme := v2.AddressScheme_DOMAIN_NAME
	if ip := net.ParseIP(host); ip != nil {
		scheme = v2.AddressScheme_IPv6
		if ip.To4() != nil {
			scheme = v2.AddressScheme_IPv4
		}
	}
	eps := &v2.Endpoints{Scheme: scheme, Addresses: []*v2.Address{{Host: host, Port: int32(n)}}}
	route, e := s.QueryRoute(s.signed(), &v2.QueryRouteRequest{Topic: s.resource(q.Target), Endpoints: eps})
	if status.Code(e) == codes.Unavailable && tlsFailed.Load() {
		return nil, errTLS
	}
	if e = checked(route.GetStatus(), e); e != nil {
		return nil, e
	}
	var out []item
	var chosen *v2.MessageQueue
	writable := false
	matches := 0
	for _, m := range route.MessageQueues {
		name := m.GetBroker().GetName()
		if m.GetId() < 0 || name == "" || m.GetTopic().GetName() != q.Target || m.GetBroker().GetId() != 0 {
			continue
		}
		out = append(out, item{Name: fmt.Sprintf("Q%d", m.Id), Partition: int(m.Id), Key: name, Info: name + "  ·  " + m.Permission.String()})
		if int(m.Id) == q.Partition && (name == q.Broker || q.Broker == "") {
			chosen = m
			matches++
		}
		if (m.Permission == v2.Permission_WRITE || m.Permission == v2.Permission_READ_WRITE) && (len(m.AcceptMessageTypes) == 0 || slices.Contains(m.AcceptMessageTypes, v2.MessageType_NORMAL)) {
			writable = true
		}
	}
	if len(out) == 0 {
		return nil, errBroker
	}
	switch q.Op {
	case "detail":
		return out, nil
	case "probe", "list":
		return []item{{Name: q.Target, Info: "gRPC"}}, nil
	}
	if q.Op == "publish" {
		if q.Broker != "auto" || q.Partition != 0 {
			return nil, invalid
		}
		if !writable {
			return nil, errDenied
		}
		return s.publish()
	}
	if chosen == nil || matches != 1 {
		return nil, invalid
	}
	if chosen.Permission != v2.Permission_READ && chosen.Permission != v2.Permission_READ_WRITE {
		return nil, errDenied
	}
	return s.browse(chosen)
}
func (s proxySession) publish() ([]item, error) {
	q := s.q
	now := timestamppb.Now()
	sys := &v2.SystemProperties{MessageId: id(), MessageType: v2.MessageType_NORMAL, BodyEncoding: v2.Encoding_IDENTITY, BornTimestamp: now, BornHost: "fdshell"}
	if q.Key != "" {
		sys.Keys = []string{q.Key}
	}
	if q.Tags != "" {
		sys.Tag = &q.Tags
	}
	msg := &v2.Message{Topic: s.resource(q.Target), Body: []byte(q.Payload), SystemProperties: sys}
	resp, e := s.SendMessage(s.signed(), &v2.SendMessageRequest{Messages: []*v2.Message{msg}})
	if e = checked(resp.GetStatus(), e); e != nil {
		return nil, e
	}
	if len(resp.Entries) != 1 {
		return nil, errBroker
	}
	ent := resp.Entries[0]
	if e = checked(ent.GetStatus(), nil); e != nil {
		return nil, e
	}
	if ent.MessageId == "" {
		return nil, errBroker
	}
	return []item{{Name: q.Target, Partition: -1, Key: q.Key, Offset: ent.Offset, Info: ent.MessageId, Body: msg.Body, Time: now.AsTime().UnixMilli()}}, nil
}

// Offset RPCs are optional on Proxy deployments. Never substitute ReceiveMessage:
// doing so would make messages invisible to the consumer group.
func (s proxySession) browse(m *v2.MessageQueue) ([]item, error) {
	q := s.q
	offset := func(policy v2.QueryOffsetPolicy) (int64, error) {
		req := &v2.QueryOffsetRequest{MessageQueue: m, QueryOffsetPolicy: policy}
		if policy == v2.QueryOffsetPolicy_TIMESTAMP {
			req.Timestamp = timestamppb.New(time.UnixMilli(q.Timestamp))
		}
		r, e := s.QueryOffset(s.signed(), req)
		return r.GetOffset(), checked(r.GetStatus(), e)
	}
	if q.Op == "lag" {
		end, e := offset(v2.QueryOffsetPolicy_END)
		if e != nil {
			return nil, e
		}
		r, e := s.GetOffset(s.signed(), &v2.GetOffsetRequest{Group: s.resource(q.Key), MessageQueue: m})
		if e = checked(r.GetStatus(), e); e != nil {
			return nil, e
		}
		return []item{lagItem(
			fmt.Sprintf("Q%d", m.Id),
			m.Broker.Name,
			int(m.Id),
			r.Offset,
			end,
		)}, nil
	}
	start := q.Offset
	var e error
	if q.Timestamp > 0 {
		start, e = offset(v2.QueryOffsetPolicy_TIMESTAMP)
	} else if start < 0 {
		end, err := offset(v2.QueryOffsetPolicy_END)
		if err != nil {
			return nil, err
		}
		lo, err := offset(v2.QueryOffsetPolicy_BEGINNING)
		if err != nil {
			return nil, err
		}
		if lo == end {
			return nil, nil
		}
		start = max(lo, end-int64(q.Limit))
	}
	if e != nil {
		return nil, e
	}
	if start < 0 {
		return nil, errBroker
	}
	if q.Tags == "" {
		q.Tags = "*"
	}
	stream, e := s.PullMessage(s.signed(), &v2.PullMessageRequest{Group: s.resource("TOOLS_CONSUMER"), MessageQueue: m, Offset: start, BatchSize: int32(q.Limit), FilterExpression: &v2.FilterExpression{Type: v2.FilterType_TAG, Expression: q.Tags}, LongPollingTimeout: durationpb.New(time.Second)})
	if e != nil {
		return nil, checked(nil, e)
	}
	var out []item
	ok := false
	remaining := 4 << 20
	for {
		r, err := stream.Recv()
		if err == io.EOF && ok {
			return out, nil
		}
		if err != nil {
			return nil, checked(nil, err)
		}
		if st := r.GetStatus(); st != nil {
			if st.Code == v2.Code_MESSAGE_NOT_FOUND {
				return nil, nil
			}
			if err = checked(st, nil); err != nil {
				return nil, err
			}
			ok = true
		}
		msg := r.GetMessage()
		if msg == nil {
			continue
		}
		props := msg.GetSystemProperties()
		if props == nil || props.QueueOffset == nil || msg.GetTopic().GetName() != q.Target {
			return nil, errBroker
		}
		if !matchesTag(q.Tags, props.GetTag()) || (q.Key != "" && !hasKey(props.Keys, q.Key)) {
			continue
		}
		body := msg.Body
		if props.BodyEncoding == v2.Encoding_GZIP {
			body, err = decompress(body, 0, remaining)
			if err != nil {
				return nil, err
			}
		} else if props.BodyEncoding != v2.Encoding_IDENTITY && props.BodyEncoding != v2.Encoding_ENCODING_UNSPECIFIED {
			return nil, errUnsupported
		}
		remaining -= len(body)
		if remaining < 0 || len(out) >= q.Limit {
			return nil, errSize
		}
		out = append(out, item{Name: q.Target, Partition: int(m.Id), Offset: props.GetQueueOffset(), Body: body, Time: props.GetStoreTimestamp().AsTime().UnixMilli(), Key: strings.Join(props.Keys, " "), Info: props.GetTag()})
	}
}
func hasKey(keys []string, key string) bool {
	for _, k := range keys {
		if k == key {
			return true
		}
	}
	return false
}
