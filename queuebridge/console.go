package main

import (
	"bytes"
	"context"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"strings"
	"time"
)

// The interactive channel is separate from finite requests and has no MCP route.
// A complete header precedes keyboard packets. Its contents never enter argv.
func console(in io.Reader, out io.Writer) error {
	var length uint32
	if binary.Read(in, binary.BigEndian, &length) != nil || length == 0 || length > 64<<10 {
		return invalid
	}
	header := make([]byte, length)
	if _, err := io.ReadFull(in, header); err != nil {
		return err
	}
	var q request
	if json.Unmarshal(header, &q) != nil || q.Driver != "docker" || q.Op != "shell" || !q.Writable ||
		!objectID.MatchString(q.Target) || q.Key == "" || len(q.Key) > 256 || len(q.User) > 128 ||
		strings.ContainsAny(q.Key+q.User, "\x00\r\n") {
		return invalid
	}
	clear(header)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	deadline := time.AfterFunc(20*time.Second, cancel)
	defer deadline.Stop()
	e, err := newEngine(ctx, q)
	if err != nil {
		return err
	}
	defer e.client.CloseIdleConnections()
	if err = e.negotiate(); err != nil {
		return err
	}
	id, stream, err := e.attach(q)
	if err != nil {
		return err
	}
	defer stream.Close()
	if !deadline.Stop() {
		return context.DeadlineExceeded
	}
	if _, err = out.Write([]byte{'T'}); err != nil {
		return err
	}
	go func() {
		defer cancel()
		defer stream.Close()
		_ = e.keyboard(in, stream, id)
	}()
	_, err = io.Copy(out, stream)
	return err
}

func (e *engine) attach(q request) (string, io.ReadWriteCloser, error) {
	body := attributes{
		"Cmd": []string{q.Key}, "User": q.User, "Env": []string{"TERM=xterm-256color"},
		"Tty": true, "AttachStdin": true, "AttachStdout": true, "AttachStderr": true,
	}
	data, err := e.call("POST", "/containers/"+q.Target+"/exec", body)
	if err != nil {
		return "", nil, err
	}
	var r struct{ ID string }
	if json.Unmarshal(data, &r) != nil || !objectID.MatchString(r.ID) {
		return "", nil, invalid
	}
	req, err := http.NewRequestWithContext(
		e.ctx,
		http.MethodPost,
		e.base+"/exec/"+r.ID+"/start",
		bytes.NewBufferString(`{"Detach":false,"Tty":true}`),
	)
	if err != nil {
		return "", nil, err
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Connection", "Upgrade")
	req.Header.Set("Upgrade", "tcp")
	resp, err := e.client.Do(req)
	if err != nil {
		return "", nil, err
	}
	stream, ok := resp.Body.(io.ReadWriteCloser)
	if !ok || resp.StatusCode != http.StatusSwitchingProtocols {
		resp.Body.Close()
		return "", nil, errUnsupported
	}
	return r.ID, stream, nil
}

// A zero-length packet carries two big-endian uint16 dimensions.
func (e *engine) keyboard(in io.Reader, stream io.Writer, id string) error {
	for {
		var n uint32
		if err := binary.Read(in, binary.BigEndian, &n); err != nil {
			return err
		}
		if n > 4096 {
			return invalid
		}
		if n != 0 {
			if _, err := io.CopyN(stream, in, int64(n)); err != nil {
				return err
			}
			continue
		}
		var size [2]uint16
		if binary.Read(in, binary.BigEndian, &size) != nil || size[0] == 0 || size[1] == 0 {
			return invalid
		}
		ctx, cancel := context.WithTimeout(e.ctx, 6*time.Second)
		control := *e
		control.ctx = ctx
		path := fmt.Sprintf("/exec/%s/resize?h=%d&w=%d", id, size[0], size[1])
		_, err := control.call("POST", path, nil)
		cancel()
		if err != nil {
			return err
		}
	}
}
