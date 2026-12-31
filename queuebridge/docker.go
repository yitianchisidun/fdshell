// Docker Engine uses a fixed operation vocabulary, never a caller-supplied URL.
package main

import (
	"bytes"
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"os"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"syscall"

	"golang.org/x/sys/windows"
	"time"
)

var errMissing = errors.New("engine resource not found")
var errBusy = errors.New("engine resource in use")
var objectName = regexp.MustCompile("^[A-Za-z0-9][A-Za-z0-9_.-]{0,254}$")
var objectID = regexp.MustCompile("^(sha256:)?[0-9a-f]{64}$")
var imageRef = regexp.MustCompile("^[A-Za-z0-9][A-Za-z0-9._:/@-]{0,254}$")

type pipeConn struct{ *os.File }

func (pipeConn) LocalAddr() net.Addr  { return &net.UnixAddr{Name: "local", Net: "pipe"} }
func (pipeConn) RemoteAddr() net.Addr { return &net.UnixAddr{Name: "docker_engine", Net: "pipe"} }

type engine struct {
	ctx    context.Context
	client *http.Client
	base   string
}

// The app launches one authenticated OpenSSH channel for each Engine
// connection. The bridge receives neither an SSH password nor a command.
type engineRelay struct {
	Name, Ticket string
	PID          uint32
}

var relayID = regexp.MustCompile("^[0-9a-f]{32}$")

func (q request) enginePipe() (string, error) {
	if q.Password != "" || q.TLS {
		return "", invalid
	}
	if r := q.Relay; r != nil {
		if q.Address != "ssh" || r.PID == 0 || !relayID.MatchString(r.Name) || !relayID.MatchString(r.Ticket) {
			return "", invalid
		}
		return "\\\\.\\pipe\\fdshell-engine-" + r.Name, nil
	}
	if q.Address != "localhost:2376" {
		return "", invalid
	}
	return "\\\\.\\pipe\\docker_engine", nil
}

func newEngine(ctx context.Context, q request) (*engine, error) {
	tr := &http.Transport{DisableCompression: true, MaxResponseHeaderBytes: 65536, TLSHandshakeTimeout: 6 * time.Second}
	base := "http://local"
	if q.TLS {
		if q.Relay != nil {
			return nil, invalid
		}
		if len(q.Password) > 16384 {
			return nil, invalid
		}
		key, err := tls.X509KeyPair([]byte(q.Password), []byte(q.Password))
		if err != nil || len(key.Certificate) < 2 {
			return nil, errDenied
		}
		roots := x509.NewCertPool()
		for _, der := range key.Certificate[1:] {
			cert, e := x509.ParseCertificate(der)
			if e != nil || !cert.IsCA {
				return nil, errDenied
			}
			roots.AddCert(cert)
		}
		tr.TLSClientConfig = q.config()
		tr.TLSClientConfig.RootCAs = roots
		tr.TLSClientConfig.Certificates = []tls.Certificate{key}
		base = "https://" + q.Address
	} else {
		path, err := q.enginePipe()
		if err != nil {
			return nil, err
		}
		if q.Relay != nil {
			base = "http://ssh"
		}
		tr.DialContext = func(ctx context.Context, _, _ string) (net.Conn, error) {
			name, err := syscall.UTF16PtrFromString(path)
			if err != nil {
				return nil, err
			}
			// net/http reads and writes concurrently. A synchronous Windows
			// pipe can block the first write behind the response read.
			const securitySQOSPresent = 0x00100000 // anonymous impersonation level
			var handle syscall.Handle
			for i := 0; ; i++ {
				handle, err = syscall.CreateFile(name, syscall.GENERIC_READ|syscall.GENERIC_WRITE, 0, nil, syscall.OPEN_EXISTING, syscall.FILE_FLAG_OVERLAPPED|securitySQOSPresent, 0)
				if q.Relay == nil || !errors.Is(err, windows.ERROR_PIPE_BUSY) || i >= 100 {
					break
				}
				select {
				case <-ctx.Done():
					return nil, ctx.Err()
				case <-time.After(5 * time.Millisecond):
				}
			}
			if err != nil {
				return nil, err
			}
			f := os.NewFile(uintptr(handle), path)
			if r := q.Relay; r != nil {
				var pid uint32
				if windows.GetNamedPipeServerProcessId(windows.Handle(handle), &pid) != nil || pid != r.PID {
					f.Close()
					return nil, errDenied
				}
				if _, err = f.WriteString(r.Ticket); err != nil {
					f.Close()
					return nil, err
				}
			}
			return pipeConn{f}, nil
		}
	}
	c := &http.Client{Transport: tr, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	return &engine{ctx, c, base}, nil
}

func (e *engine) call(method, path string, body any) ([]byte, error) {
	return e.callWithAuth(method, path, body, "")
}
func (e *engine) callWithAuth(method, path string, body any, auth string) ([]byte, error) {
	var data []byte
	if body != nil {
		var err error
		data, err = json.Marshal(body)
		if err != nil {
			return nil, err
		}
	}
	req, err := http.NewRequestWithContext(e.ctx, method, e.base+path, bytes.NewReader(data))
	if err != nil {
		return nil, err
	}
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	if auth != "" {
		req.Header.Set("X-Registry-Auth", auth)
	}
	res, err := e.client.Do(req)
	if err != nil {
		return nil, err
	}
	defer res.Body.Close()
	switch res.StatusCode {
	case 401, 403:
		return nil, errDenied
	case 404:
		return nil, errMissing
	case 409, 304:
		return nil, errBusy
	}
	if res.StatusCode < 200 || res.StatusCode >= 300 {
		return nil, errors.New("engine rejected request")
	}
	out, err := io.ReadAll(io.LimitReader(res.Body, 4<<20+1))
	if len(out) > 4<<20 {
		return nil, errSize
	}
	return out, err
}

func (e *engine) get(path string, dst any) error {
	b, err := e.call("GET", path, nil)
	if err != nil {
		return err
	}
	return json.Unmarshal(b, dst)
}
func (e *engine) negotiate() error {
	var err error
	var version struct{ ApiVersion, MinAPIVersion, Version string }
	if err = e.get("/version", &version); err != nil {
		return err
	}
	var hi, lo int
	if _, err = fmt.Sscanf(version.ApiVersion, "1.%d", &hi); err != nil || hi < 41 {
		return errUnsupported
	}
	if version.MinAPIVersion != "" {
		if _, err = fmt.Sscanf(version.MinAPIVersion, "1.%d", &lo); err != nil || lo > 51 {
			return errUnsupported
		}
	}
	e.base += fmt.Sprintf("/v1.%d", min(hi, 51))
	return nil
}

func docker(ctx context.Context, q request) ([]item, error) {
	maxPayload := 8192
	if strings.HasPrefix(q.Op, "compose") {
		maxPayload = 256 << 10
	}
	if len(q.Payload) > maxPayload || len(q.Target) > 256 || len(q.Key) > 256 || len(q.Tags) > 256 {
		return nil, invalid
	}
	switch q.Op {
	case "apps", "probe", "containers", "images", "networks", "volumes", "info", "inspect", "logs", "stats", "top", "history", "network", "volume", "changes", "events", "disk":
	default:
		if !q.Writable {
			return nil, errDenied
		}
	}
	e, err := newEngine(ctx, q)
	if err != nil {
		return nil, err
	}
	defer e.client.CloseIdleConnections()
	if err = e.negotiate(); err != nil {
		return nil, err
	}
	if q.Op == "probe" {
		return nil, nil
	}
	switch q.Op {
	case "apps":
		return e.apps()
	case "composeReview", "composeRender", "composeApply":
		return e.cli(q)
	case "containers", "images", "networks", "volumes":
		return e.list(q.Op)
	case "info", "events", "disk":
		return e.system(q.Op)
	case "cpin", "cpout", "saveimage", "loadimage", "exportfs", "build", "push", "composeCheck", "composeList", "composeUp", "composeDown", "composeStop", "composeStart", "composeLogs":
		return e.cli(q)
	case "run", "newnet", "newvol", "pull":
		return e.create(q)
	case "volume", "rmvol":
		if !objectName.MatchString(q.Target) {
			return nil, invalid
		}
	default:
		if !objectID.MatchString(q.Target) {
			return nil, invalid
		}
	}
	return e.object(q)
}

func (e *engine) list(op string) ([]item, error) {
	var out []item
	switch op {
	case "containers":
		var rows []struct {
			ID, Image, State, Status string
			Names                    []string
			Labels                   map[string]string
			Ports                    []struct {
				IP, Type                string
				PublicPort, PrivatePort int
			}
		}
		if err := e.get("/containers/json?all=1", &rows); err != nil {
			return nil, err
		}
		for _, r := range rows {
			if !objectID.MatchString(r.ID) {
				continue
			}
			name := r.ID[:12]
			if len(r.Names) > 0 {
				name = strings.TrimPrefix(r.Names[0], "/")
			}
			info := r.Image
			if project := r.Labels["com.docker.compose.project"]; project != "" {
				info = project + "  /  " + info
			}
			for _, p := range r.Ports {
				if p.PublicPort != 0 {
					info += fmt.Sprintf("  ·  %d → %d/%s", p.PublicPort, p.PrivatePort, p.Type)
				}
			}
			out = append(out, item{Name: name, Key: r.ID, Kind: r.State, Info: info})
		}
	case "images":
		var rows []struct {
			ID            string
			RepoTags      []string
			Size, Created int64
		}
		if err := e.get("/images/json", &rows); err != nil {
			return nil, err
		}
		for _, r := range rows {
			name := strings.Join(r.RepoTags, ", ")
			if name == "" {
				name = r.ID
			}
			out = append(out, item{Name: name, Key: r.ID, Kind: fmt.Sprintf("%.1f MiB", float64(r.Size)/(1<<20)), Info: r.ID, Time: r.Created * 1000})
		}
	case "networks":
		var rows []struct {
			ID, Name, Driver, Scope string
			IPAM                    struct{ Config []struct{ Subnet string } }
		}
		if err := e.get("/networks", &rows); err != nil {
			return nil, err
		}
		for _, r := range rows {
			info := r.Scope
			for _, c := range r.IPAM.Config {
				info += "  " + c.Subnet
			}
			out = append(out, item{Name: r.Name, Key: r.ID, Kind: r.Driver, Info: info})
		}
	case "volumes":
		var data struct {
			Volumes []struct{ Name, Driver, Scope string }
		}
		if err := e.get("/volumes", &data); err != nil {
			return nil, err
		}
		for _, r := range data.Volumes {
			out = append(out, item{Name: r.Name, Key: r.Name, Kind: r.Driver, Info: r.Scope})
		}
	}
	sort.Slice(out, func(i, j int) bool { return out[i].Name < out[j].Name })
	return out, nil
}

type attributes = map[string]any

func selected(src attributes, keys ...string) attributes {
	dst := attributes{}
	for _, k := range keys {
		if v, ok := src[k]; ok {
			dst[k] = v
		}
	}
	return dst
}
func displayTimes(v any) {
	switch obj := v.(type) {
	case []any:
		for _, x := range obj {
			displayTimes(x)
		}
	case []attributes:
		for _, x := range obj {
			displayTimes(x)
		}
	case attributes:
		for key, x := range obj {
			switch key {
			case "Created", "CreatedAt", "StartedAt", "FinishedAt", "time", "read", "preread":
				var stamp time.Time
				switch value := x.(type) {
				case string:
					stamp, _ = time.Parse(time.RFC3339Nano, value)
				case float64:
					stamp = time.Unix(int64(value), 0)
				case int64:
					stamp = time.Unix(value, 0)
				}
				if !stamp.IsZero() {
					obj[key] = stamp.Local().Format("2006-01-02 15:04:05.000 -07:00")
				} else if x == "0001-01-01T00:00:00Z" {
					delete(obj, key)
				}
			default:
				displayTimes(x)
			}
		}
	}
}
func pretty(v any) ([]item, error) {
	displayTimes(v)
	b, err := json.MarshalIndent(v, "", "  ")
	return []item{{Body: b}}, err
}
func (e *engine) system(op string) ([]item, error) {
	var obj attributes
	switch op {
	case "info":
		if err := e.get("/info", &obj); err != nil {
			return nil, err
		}
		return pretty(selected(obj, "Name", "ServerVersion", "OperatingSystem", "KernelVersion", "Architecture", "NCPU", "MemTotal", "Driver", "Containers", "ContainersRunning", "ContainersPaused", "ContainersStopped", "Images"))
	case "disk":
		if err := e.get("/system/df", &obj); err != nil {
			return nil, err
		}
		out := selected(obj, "LayersSize")
		for _, key := range []string{"Images", "Containers", "Volumes", "BuildCache"} {
			rows, _ := obj[key].([]any)
			out[key] = len(rows)
		}
		return pretty(out)
	default:
		now := time.Now().Unix()
		data, err := e.call("GET", fmt.Sprintf("/events?since=%d&until=%d", now-3600, now-1), nil)
		if err != nil {
			return nil, err
		}
		dec := json.NewDecoder(bytes.NewReader(data))
		out := []attributes{}
		for dec.More() {
			var v struct {
				Type, Action string
				Time         int64
				Actor        struct{ ID string }
			}
			if err = dec.Decode(&v); err != nil {
				return nil, err
			}
			out = append(out, attributes{"time": v.Time, "type": v.Type, "action": v.Action, "id": v.Actor.ID})
		}
		return pretty(out)
	}
}
func (e *engine) create(q request) ([]item, error) {
	name := q.Target
	if q.Op != "pull" && !objectName.MatchString(name) {
		return nil, invalid
	}
	var err error
	switch q.Op {
	case "newnet":
		_, err = e.call("POST", "/networks/create", attributes{"Name": name, "Driver": "bridge"})
	case "newvol":
		_, err = e.call("POST", "/volumes/create", attributes{"Name": name, "Driver": "local"})
	case "pull":
		if !imageRef.MatchString(name) {
			return nil, invalid
		}
		repo, tag := name, "latest"
		if base, digest, found := strings.Cut(name, "@"); found {
			if base == "" || !hubHash.MatchString(digest) {
				return nil, invalid
			}
			repo, tag = base, digest
		} else if i := strings.LastIndex(name, ":"); i > strings.LastIndex(name, "/") {
			repo, tag = name[:i], name[i+1:]
		}
		auth, err := registryHeader(q)
		if err != nil {
			return nil, err
		}
		path := "/images/create?fromImage=" + url.QueryEscape(repo) + "&tag=" + url.QueryEscape(tag)
		data, ex := e.callWithAuth(
			"POST",
			path,
			nil,
			auth,
		)
		if ex != nil {
			return nil, ex
		}
		dec := json.NewDecoder(bytes.NewReader(data))
		ok := false
		for dec.More() {
			var rec struct{ Error, Status string }
			if dec.Decode(&rec) != nil || rec.Error != "" {
				return nil, errors.New("image pull failed")
			}
			ok = rec.Status != ""
		}
		if !ok {
			return nil, invalid
		}
	case "run":
		if !imageRef.MatchString(q.Key) {
			return nil, invalid
		}
		opts := attributes{"Image": q.Key}
		if q.Payload != "" {
			var argv []string
			if json.Unmarshal([]byte(q.Payload), &argv) != nil || len(argv) == 0 {
				return nil, invalid
			}
			opts["Cmd"] = argv
		}
		host := attributes{"SecurityOpt": []string{"no-new-privileges=true"}}
		if q.Tags != "" {
			a, b, ok := strings.Cut(q.Tags, ":")
			if !ok {
				return nil, invalid
			}
			h, e1 := strconv.ParseUint(a, 10, 16)
			c, e2 := strconv.ParseUint(b, 10, 16)
			if h == 0 || c == 0 || e1 != nil || e2 != nil {
				return nil, invalid
			}
			key := b + "/tcp"
			opts["ExposedPorts"] = attributes{key: attributes{}}
			host["PortBindings"] = attributes{key: []attributes{{"HostIp": "127.0.0.1", "HostPort": a}}}
		}
		if q.Network != "" {
			if !objectName.MatchString(q.Network) || q.Network == "host" {
				return nil, invalid
			}
			host["NetworkMode"] = q.Network
		}
		if q.Volume != "" || q.Mount != "" {
			if !objectName.MatchString(q.Volume) || !strings.HasPrefix(q.Mount, "/") || len(q.Mount) < 2 || len(q.Mount) > 256 || strings.Contains(q.Mount, "..") || strings.ContainsAny(q.Mount, "\x00\r\n") {
				return nil, invalid
			}
			var volume struct{ Driver string }
			if ex := e.get("/volumes/"+q.Volume, &volume); ex != nil {
				return nil, ex
			}
			if volume.Driver != "local" {
				return nil, invalid
			}
			host["Mounts"] = []attributes{{"Type": "volume", "Source": q.Volume, "Target": q.Mount}}
		}
		if q.Restart != "" {
			switch q.Restart {
			case "no", "always", "unless-stopped", "on-failure":
				host["RestartPolicy"] = attributes{"Name": q.Restart}
			default:
				return nil, invalid
			}
		}
		opts["HostConfig"] = host
		data, ex := e.call("POST", "/containers/create?name="+url.QueryEscape(name), opts)
		if ex != nil {
			return nil, ex
		}
		var created struct{ ID string }
		if json.Unmarshal(data, &created) != nil || !objectID.MatchString(created.ID) {
			return nil, invalid
		}
		if _, err := e.call("POST", "/containers/"+created.ID+"/start", nil); err != nil {
			return nil, err
		}
		// The name can be reassigned before the caller verifies the result.
		return []item{{Key: created.ID, Name: name}}, nil
	}
	return nil, err
}

func demux(raw []byte) ([]byte, error) {
	var text []byte
	for len(raw) > 0 {
		if len(raw) < 8 || raw[0] > 2 || raw[1] != 0 || raw[2] != 0 || raw[3] != 0 {
			return nil, invalid
		}
		n := int(binary.BigEndian.Uint32(raw[4:8]))
		if n > len(raw)-8 {
			return nil, invalid
		}
		text = append(text, raw[8:n+8]...)
		raw = raw[n+8:]
	}
	return text, nil
}
func (e *engine) object(q request) ([]item, error) {
	id := q.Target
	c := "/containers/" + id
	var obj attributes
	var err error
	switch q.Op {
	case "inspect", "logs":
		if err = e.get(c+"/json", &obj); err != nil {
			return nil, err
		}
		config, _ := obj["Config"].(map[string]any)
		if q.Op == "logs" {
			data, ex := e.call("GET", c+containerLogPath(q), nil)
			if ex != nil {
				return nil, ex
			}
			if config["Tty"] != true {
				data, ex = demux(data)
			}
			return []item{{Body: data}}, ex
		}
		state, _ := obj["State"].(map[string]any)
		networks, _ := obj["NetworkSettings"].(map[string]any)
		out := selected(obj, "Id", "Name", "Created", "RestartCount", "Platform")
		out["Config"] = selected(config, "Image", "WorkingDir", "User", "ExposedPorts", "Tty")
		out["State"] = selected(state, "Status", "Pid", "ExitCode", "StartedAt", "FinishedAt", "OOMKilled")
		out["Network"] = selected(networks, "Ports", "Networks")
		return pretty(out)
	case "stats":
		if err = e.get(c+"/stats?stream=false", &obj); err != nil {
			return nil, err
		}
		out := selected(obj, "cpu_stats", "memory_stats", "networks", "pids_stats", "blkio_stats")
		number := func(path ...string) float64 {
			var v any = obj
			for _, k := range path {
				m, _ := v.(map[string]any)
				v = m[k]
			}
			f, _ := v.(float64)
			return f
		}
		cpu := number("cpu_stats", "cpu_usage", "total_usage") - number("precpu_stats", "cpu_usage", "total_usage")
		system := number("cpu_stats", "system_cpu_usage") - number("precpu_stats", "system_cpu_usage")
		cores := number("cpu_stats", "online_cpus")
		if system > 0 && cpu >= 0 && cores > 0 && number("precpu_stats", "system_cpu_usage") > 0 {
			out["CPU"] = fmt.Sprintf("%.2f %%", 100*cores*cpu/system)
		}
		if maxMem := number("memory_stats", "limit"); maxMem > 0 {
			out["RAM"] = fmt.Sprintf("%.1f / %.1f MiB", number("memory_stats", "usage")/(1<<20), maxMem/(1<<20))
		}
		out["PIDs"] = number("pids_stats", "current")
		return pretty(out)
	case "changes", "history", "top":
		path := c + "/" + q.Op
		if q.Op == "history" {
			path = "/images/" + id + "/history"
		}
		var value any
		if err = e.get(path, &value); err != nil {
			return nil, err
		}
		if q.Op == "history" {
			rows, _ := value.([]any)
			for i, r := range rows {
				m, _ := r.(map[string]any)
				rows[i] = selected(m, "Id", "Created", "Size", "Tags")
			}
		}
		return pretty(value)
	case "volume", "network":
		if err = e.get("/"+q.Op+"s/"+id, &obj); err != nil {
			return nil, err
		}
		return pretty(selected(obj, "Id", "Name", "Driver", "Scope", "Created", "CreatedAt", "Internal", "IPAM", "Containers", "Mountpoint"))
	case "start", "pause", "unpause", "stop", "restart":
		suffix := ""
		if q.Op == "stop" || q.Op == "restart" {
			suffix = "?t=5"
		}
		_, err = e.call("POST", c+"/"+q.Op+suffix, nil)
	case "rename":
		if !objectName.MatchString(q.Key) {
			return nil, invalid
		}
		_, err = e.call("POST", c+"/rename?name="+url.QueryEscape(q.Key), nil)
	case "rm":
		_, err = e.call("DELETE", c, nil)
	case "rmvol":
		_, err = e.call("DELETE", "/volumes/"+id, nil)
	case "rmnet":
		_, err = e.call("DELETE", "/networks/"+id, nil)
	case "rmi":
		_, err = e.call("DELETE", "/images/"+id+"?noprune=true", nil)
	case "connect", "disconnect":
		if !objectName.MatchString(q.Key) {
			return nil, invalid
		}
		_, err = e.call("POST", "/networks/"+id+"/"+q.Op, attributes{"Container": q.Key})
	case "tag":
		if !imageRef.MatchString(q.Key) || !objectName.MatchString(q.Tags) {
			return nil, invalid
		}
		_, err = e.call("POST", "/images/"+id+"/tag?repo="+url.QueryEscape(q.Key)+"&tag="+url.QueryEscape(q.Tags), nil)
	case "exec":
		var argv []string
		if json.Unmarshal([]byte(q.Payload), &argv) != nil || len(argv) == 0 {
			return nil, invalid
		}
		data, ex := e.call("POST", c+"/exec", attributes{"Cmd": argv, "AttachStderr": true, "AttachStdout": true})
		if ex != nil {
			return nil, ex
		}
		var exec struct{ ID string }
		if json.Unmarshal(data, &exec) != nil || !objectID.MatchString(exec.ID) {
			return nil, invalid
		}
		data, ex = e.call("POST", "/exec/"+exec.ID+"/start", attributes{"Detach": false, "Tty": false})
		if ex != nil {
			return nil, ex
		}
		text, ex := demux(data)
		if ex != nil {
			return nil, ex
		}
		var status struct {
			ExitCode int
			Running  bool
		}
		if ex = e.get("/exec/"+exec.ID+"/json", &status); ex != nil {
			return nil, ex
		}
		if status.Running {
			return nil, errBusy
		}
		return []item{{Body: append([]byte(fmt.Sprintf("exit %d\n", status.ExitCode)), text...)}}, nil
	default:
		return nil, invalid
	}
	return nil, err
}

func containerLogPath(q request) string {
	const path = "/logs?stdout=1&stderr=1&tail=200"
	if q.Key != "timeline" {
		return path
	}
	options := "&timestamps=1"
	if q.Timestamp > 0 {
		options += "&since=" + strconv.FormatInt(q.Timestamp, 10)
	}
	return path + options
}
