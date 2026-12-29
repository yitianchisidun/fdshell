package main

import (
	"bytes"
	"context"
	"crypto/tls"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/http/httptest"
	"testing"
)

func TestConnectionCause(t *testing.T) {
	for _, tt := range []struct {
		name string
		err  error
		want string
	}{
		{"certificate", &tls.CertificateVerificationError{Err: errors.New("sentinel")}, "tls"},
		{"plain-on-tls", tls.RecordHeaderError{}, "tls"},
		{"dns", &net.DNSError{Name: "private"}, "connection"},
		{"timeout", context.DeadlineExceeded, "timeout"},
		{"early-close", io.ErrUnexpectedEOF, "connection"},
		{"misleading-text", errors.New("x509: certificate TLS timeout"), "broker"},
	} {
		t.Run(tt.name, func(t *testing.T) {
			if got := connectionError(fmt.Errorf("wrapped: %w", tt.err)); got != tt.want {
				t.Fatalf("got %q, want %q", got, tt.want)
			}
		})
	}
}

func TestQueueTrustFailures(t *testing.T) {
	s := httptest.NewUnstartedServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		t.Error("untrusted server received application data")
	}))
	s.Config.ErrorLog = log.New(io.Discard, "", 0)
	s.EnableHTTP2 = true
	s.StartTLS()
	defer s.Close()
	address := s.Listener.Addr().String()
	for _, tt := range []struct {
		name, driver, op string
		proxy            bool
	}{
		{"kafka", "kafka", "probe", false},
		{"amqp", "rabbitmq", "probe", false},
		{"management", "rabbitmq", "list", false},
		{"remoting", "rocketmq", "probe", false},
		{"grpc", "rocketmq", "probe", true},
	} {
		t.Run(tt.name, func(t *testing.T) {
			q := request{Address: address, Driver: tt.driver, Op: tt.op, Limit: 1, TLS: true, Proxy: tt.proxy}
			if q.Proxy {
				q.Topic = "fixture"
			}
			if q.Op == "list" {
				q.Management = uint16(s.Listener.Addr().(*net.TCPAddr).Port)
			}
			body, err := json.Marshal(q)
			if err != nil {
				t.Fatal(err)
			}
			if got := execute(bytes.NewReader(body), io.Discard); got.Error != "tls" {
				t.Fatalf("expected a TLS failure, got %q", got.Error)
			}
		})
	}
}

func TestQueueTransportFailureIsNotAnAuthenticationFailure(t *testing.T) {
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	addr := listener.Addr().String()
	if err = listener.Close(); err != nil {
		t.Fatal(err)
	}
	for _, driver := range []string{"kafka", "rocketmq", "rabbitmq"} {
		t.Run(driver, func(t *testing.T) {
			_, err := run(t.Context(), request{Driver: driver, Address: addr, Op: "probe", Limit: 1, TLS: true})
			if connectionError(err) != "connection" {
				t.Fatalf("wrong transport category: %T", err)
			}
		})
	}
}

func TestRabbitManagementExplicitDenial(t *testing.T) {
	s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Error(w, "sentinel", http.StatusForbidden)
	}))
	defer s.Close()
	addr := s.Listener.Addr()
	_, err := run(t.Context(), request{Driver: "rabbitmq", Address: addr.String(), Management: uint16(addr.(*net.TCPAddr).Port), Op: "list", Limit: 1})
	if !errors.Is(err, errDenied) {
		t.Fatalf("expected an explicit denial, got %T", err)
	}
}
