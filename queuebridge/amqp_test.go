package main

import (
	"encoding/binary"
	"fmt"
	"io"
	"net"
	"testing"
	"time"
)

// Minimal AMQP peer to check that browsing never positively acknowledges a delivery.
type peer struct {
	net.Conn
	err error
}

func (p *peer) send(kind, channel byte, data []byte) {
	if p.err != nil {
		return
	}
	frame := binary.BigEndian.AppendUint32([]byte{kind, 0, channel}, uint32(len(data)))
	_, p.err = p.Write(append(append(frame, data...), 206))
}
func (p *peer) method(channel, class, id byte, params string) {
	p.send(1, channel, append([]byte{0, class, 0, id}, params...))
}
func (p *peer) expect(kind, class, id byte) []byte {
	if p.err != nil {
		return nil
	}
	var h [7]byte
	if _, p.err = io.ReadFull(p, h[:]); p.err != nil {
		return nil
	}
	size := binary.BigEndian.Uint32(h[3:])
	if size > 1<<20 || h[0] != kind {
		p.err = invalid
		return nil
	}
	data := make([]byte, size+1)
	if _, p.err = io.ReadFull(p, data); p.err != nil {
		return nil
	}
	if kind == 1 && (size < 4 || data[1] != class || data[3] != id) {
		p.err = fmt.Errorf("wanted %d.%d, got %x", class, id, data[:min(4, len(data))])
	}
	return data[:size]
}
func serveAMQP(c net.Conn, op string) error {
	defer c.Close()
	if err := c.SetDeadline(time.Now().Add(4 * time.Second)); err != nil {
		return err
	}
	var header [8]byte
	if _, err := io.ReadFull(c, header[:]); err != nil {
		return err
	}
	p := peer{Conn: c}
	p.method(0, 10, 10, "\x00\x09\x00\x00\x00\x00\x00\x00\x00\x05PLAIN\x00\x00\x00\x05en_US")
	p.expect(1, 10, 11)
	p.method(0, 10, 30, "\x00\x10\x00\x02\x00\x00\x00\x00")
	p.expect(1, 10, 31)
	p.expect(1, 10, 40)
	p.method(0, 10, 41, "\x00")
	p.expect(1, 20, 10)
	p.method(1, 20, 11, "\x00\x00\x00\x00")
	switch op {
	case "publish", "nack", "return":
		p.expect(1, 85, 10)
		p.method(1, 85, 11, "")
		p.expect(1, 60, 40)
		p.expect(2, 0, 0)
		if string(p.expect(3, 0, 0)) != "hello" {
			return invalid
		}
		if op == "return" {
			p.method(1, 60, 50, "\x01\x38\x08NO_ROUTE\x00\x04jobs")
			p.send(2, 1, []byte{0, 60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0})
			p.send(3, 1, []byte("hello"))
		}
		method := byte(80)
		if op == "nack" {
			method = 120
		}
		p.method(1, 60, method, "\x00\x00\x00\x00\x00\x00\x00\x01\x00")
	case "oversize":
		p.expect(1, 60, 70)
		p.method(1, 60, 71, "\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x04jobs\x00\x00\x00\x00")
		// The body fits the reply budget on its own. The two names push it over.
		p.send(2, 1, []byte{0, 60, 0, 0, 0, 0, 0, 0, 0, 64, 0, 0, 0, 0})
		chunk := make([]byte, 64<<10)
		for range 64 {
			p.send(3, 1, chunk)
		}
		// Expect channel.close below, never a basic.ack for an unreturnable result.
	case "ack", "requeue", "mcp-limit":
		p.expect(1, 60, 70)
		p.method(1, 60, 71, "\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x04jobs\x00\x00\x00\x00")
		p.send(2, 1, []byte{0, 60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0})
		p.send(3, 1, []byte("hello"))
		if op == "ack" {
			p.expect(1, 60, 80)
		} else if op == "requeue" {
			nack := p.expect(1, 60, 120)
			if len(nack) != 13 || nack[12] != 3 {
				return invalid
			}
		}
	}
	p.expect(1, 20, 40)
	p.method(1, 20, 41, "")
	p.expect(1, 10, 50)
	p.method(0, 10, 51, "")
	return p.err
}
func TestRabbitDelivery(t *testing.T) {
	for _, op := range []string{"probe", "publish", "requeue", "ack", "oversize", "mcp-limit", "nack", "return"} {
		t.Run(op, func(t *testing.T) {
			listener, err := net.Listen("tcp", "127.0.0.1:0")
			if err != nil {
				t.Fatal(err)
			}
			defer listener.Close()
			done := make(chan error, 1)
			go func() {
				c, err := listener.Accept()
				if err == nil {
					err = serveAMQP(c, op)
				}
				done <- err
			}()
			requestOp := op
			wantErr := map[string]error{"return": errRouting, "nack": errBroker}[op]
			if wantErr != nil {
				requestOp = "publish"
			}
			if op == "oversize" || op == "mcp-limit" {
				requestOp, wantErr = "ack", errSize
			}
			ackLimit := map[string]int{"mcp-limit": 80, "ack": 5799}[op]
			items, err := run(t.Context(), request{
				AckLimit: ackLimit,
				Driver:   "rabbitmq", Op: requestOp, Target: "jobs", Payload: "hello",
				Writable: true, User: "local", Address: listener.Addr().String(), Limit: 1,
			})
			if e := <-done; e != nil {
				t.Error(e)
			}
			if err != wantErr || wantErr == nil && op != "probe" && (len(items) != 1 || string(items[0].Body) != "hello") {
				t.Fatal(items, err)
			}
		})
	}
}
