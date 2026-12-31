package main

import (
	"archive/tar"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"crypto/tls"
	"encoding/hex"
	"encoding/json"
	"errors"
	"golang.org/x/sys/windows"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path"
	"path/filepath"
	"strings"
	"syscall"
	"time"
	"unsafe"
)

var errTool = errors.New("docker tool failed")
var errLocal = errors.New("invalid local file")
var binaries = map[string]string{
	"docker.exe":         "d030583674a72834f08ada170e71cf42339ee5528b93fda65ad939f8b546a50c",
	"docker-compose.exe": "7a0e8c884521adfb5dbf7c6250f89172cd7f5cb68ce284c401cc3fe1a116f988",
	"docker-buildx.exe":  "4a665d2c71f6f87a42313cb8847b8e834e2dfb1626a1b57fcdbaacf41a6c8387",
}

// Each isolated bridge owns one CLI job. It cannot pass private keys to
// plugin processes. The pipe is unguessable, local, owner only and short lived.
func localEndpoint(ctx context.Context, e *engine) (string, error) {
	tr, ok := e.client.Transport.(*http.Transport)
	if !ok {
		return "", invalid
	}
	if tr.TLSClientConfig == nil && strings.HasPrefix(e.base, "http://local/") {
		return "npipe:////./pipe/docker_engine", nil
	}
	user, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		return "", err
	}
	sd, err := windows.SecurityDescriptorFromString("D:P(A;;GA;;;" + user.User.Sid.String() + ")")
	if err != nil {
		return "", err
	}
	name := "fdshell-" + rand.Text()
	path, err := windows.UTF16PtrFromString("\\\\.\\pipe\\" + name)
	if err != nil {
		return "", err
	}
	var sa windows.SecurityAttributes
	sa.Length = uint32(unsafe.Sizeof(sa))
	sa.SecurityDescriptor = sd
	create := func() (windows.Handle, error) {
		return windows.CreateNamedPipe(path, windows.PIPE_ACCESS_DUPLEX|windows.FILE_FLAG_OVERLAPPED, windows.PIPE_REJECT_REMOTE_CLIENTS, 64, 65536, 65536, 0, &sa)
	}
	h, err := create()
	if err != nil {
		return "", err
	}
	endpoint := strings.SplitN(strings.TrimPrefix(e.base, "https://"), "/", 2)[0]
	connect := tr.DialContext
	if tr.TLSClientConfig != nil {
		connect = (&tls.Dialer{Config: tr.TLSClientConfig}).DialContext
	}
	go func() {
		for ctx.Err() == nil {
			event, ex := windows.CreateEvent(nil, 1, 0, nil)
			if ex != nil {
				break
			}
			ov := windows.Overlapped{HEvent: event}
			ex = windows.ConnectNamedPipe(h, &ov)
			if ex == windows.ERROR_IO_PENDING {
				var n uint32
				ex = windows.GetOverlappedResult(h, &ov, &n, true)
			}
			windows.CloseHandle(event)
			if ex != nil && ex != windows.ERROR_PIPE_CONNECTED {
				break
			}
			f := os.NewFile(uintptr(h), name)
			go func() {
				defer f.Close()
				peer, ex := connect(ctx, "tcp", endpoint)
				if ex != nil {
					return
				}
				defer peer.Close()
				done := make(chan struct{}, 2)
				go func() { _, _ = io.Copy(peer, f); done <- struct{}{} }()
				go func() { _, _ = io.Copy(f, peer); done <- struct{}{} }()
				select {
				case <-ctx.Done():
				case <-done:
				}
			}()
			h, ex = create()
			if ex != nil {
				return
			}
		}
		windows.CloseHandle(h)
	}()
	return "npipe:////./pipe/" + name, nil
}

// Kill the whole tree when the single-request bridge exits, including
// cancellation by the desktop. No process identifiers supplied by callers.
func ownJob() (windows.Handle, error) {
	h, err := windows.CreateJobObject(nil, nil)
	if err != nil {
		return 0, err
	}
	var info windows.JOBOBJECT_EXTENDED_LIMIT_INFORMATION
	info.BasicLimitInformation.LimitFlags = windows.JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
	_, err = windows.SetInformationJobObject(h, windows.JobObjectExtendedLimitInformation, uintptr(unsafe.Pointer(&info)), uint32(unsafe.Sizeof(info)))
	if err == nil {
		err = windows.AssignProcessToJobObject(h, windows.CurrentProcess())
	}
	if err != nil {
		windows.CloseHandle(h)
		return 0, err
	}
	// Owned by the process. Closing it would terminate the bridge itself.
	return h, nil
}
func verified(dir string) bool {
	if !filepath.IsAbs(dir) {
		return false
	}
	for n, sum := range binaries {
		path := filepath.Join(dir, n)
		f, err := os.Open(path)
		if err != nil {
			return false
		}
		hash := sha256.New()
		_, err = io.Copy(hash, io.LimitReader(f, 100<<20))
		f.Close()
		if err != nil || hex.EncodeToString(hash.Sum(nil)) != sum {
			return false
		}
	}
	return true
}
func localPath(name string) bool {
	return len(name) > 3 && filepath.IsAbs(name) && len(filepath.VolumeName(name)) == 2 && !strings.ContainsAny(name[2:], ":\r\n\x00")
}
func arguments(q request) ([]string, error) {
	switch q.Op {
	case "composeReview", "composeRender", "composeApply":
		return stackArgs(q)
	case "cpout", "cpin":
		if !objectID.MatchString(q.Target) || strings.Contains(q.Target, ":") || !path.IsAbs(q.Key) || path.Clean(q.Key) != q.Key || strings.ContainsAny(q.Key, "\r\n\x00:") {
			return nil, invalid
		}
		if q.Op == "cpout" {
			return []string{"container", "cp", q.Target + ":" + q.Key, "-"}, nil
		}
		if st, ex := os.Lstat(q.Local); ex != nil || !st.Mode().IsRegular() {
			return nil, errLocal
		}
		return []string{"container", "cp", q.Local, q.Target + ":" + q.Key}, nil
	case "saveimage", "exportfs":
		if !objectID.MatchString(q.Target) {
			return nil, invalid
		}
		if q.Op == "saveimage" {
			if q.Key != "" {
				if !imageRef.MatchString(q.Key) {
					return nil, invalid
				}
				return []string{"image", "save", q.Key}, nil
			}
			return []string{"image", "save", q.Target}, nil
		}
		return []string{"container", "export", q.Target}, nil
	case "loadimage":
		return []string{"image", "load"}, nil
	case "push":
		if !imageRef.MatchString(q.Key) || !strings.Contains(q.Key, "/") || !objectID.MatchString(q.Target) {
			return nil, invalid
		}
		return []string{"image", "push", q.Key}, nil
	case "build":
		if !imageRef.MatchString(q.Key) {
			return nil, invalid
		}
		return []string{"buildx", "build", "--network=none", "--load", "--tag", q.Key, q.Local}, nil
	case "composeCheck", "composeList", "composeUp", "composeDown", "composeStop", "composeStart", "composeLogs":
		ext := strings.ToLower(filepath.Ext(q.Local))
		if ext != ".yaml" && ext != ".yml" {
			return nil, invalid
		}
		args := []string{"compose", "--ansi", "never", "--file", q.Local}
		switch q.Op {
		case "composeCheck":
			args = append(args, "config", "--services")
		case "composeList":
			args = append(args, "ps", "--all")
		case "composeUp":
			args = append(args, "up", "--detach", "--no-build", "--pull", "never")
		case "composeDown":
			args = append(args, "down", "--timeout", "10")
		case "composeStop":
			args = append(args, "stop")
		case "composeStart":
			args = append(args, "start")
		case "composeLogs":
			args = append(args, "logs", "--no-color", "--tail", "100")
		}
		return args, nil
	}
	return nil, invalid
}

// Accept exactly one ordinary file. The archive's path and metadata are
// untrusted and never used to choose a local destination.
func receiveFile(cmd *exec.Cmd, dst io.Writer) error {
	stream, err := cmd.StdoutPipe()
	if err != nil {
		return err
	}
	if err = cmd.Start(); err != nil {
		return err
	}
	tr := tar.NewReader(stream)
	h, err := tr.Next()
	if err == nil && h.Typeflag == tar.TypeReg && h.Size >= 0 && h.Size <= 1<<30 {
		_, err = io.CopyN(dst, tr, h.Size)
		if err == nil {
			if _, end := tr.Next(); end != io.EOF {
				err = invalid
			}
		}
		if err == nil {
			_, err = io.Copy(io.Discard, stream)
		}
	} else {
		err = invalid
	}
	if err != nil {
		stream.Close()
		_ = cmd.Process.Kill()
	}
	if exit := cmd.Wait(); exit != nil {
		return exit
	}
	return err
}

type limitedText struct{ data []byte }

func (w *limitedText) Write(p []byte) (int, error) {
	n := min(65536-len(w.data), len(p))
	w.data = append(w.data, p[:n]...)
	return len(p), nil
}
func (e *engine) cli(q request) ([]item, error) {
	args, err := arguments(q)
	if err != nil {
		return nil, err
	}
	if !verified(q.Tools) {
		return nil, errTool
	}
	inline := q.Op == "composeReview" || q.Op == "composeRender" || q.Op == "composeApply"
	if !inline && q.Op != "push" && !localPath(q.Local) {
		return nil, errLocal
	}
	if q.Op == "push" || q.Op == "saveimage" && q.Key != "" {
		var obj struct{ RepoTags []string }
		if err = e.get("/images/"+q.Target+"/json", &obj); err != nil {
			return nil, err
		}
		found := false
		for _, s := range obj.RepoTags {
			if s == q.Key {
				found = true
			}
		}
		if !found {
			return nil, errBusy
		}
	}
	if _, err = ownJob(); err != nil {
		return nil, errTool
	}
	host, err := localEndpoint(e.ctx, e)
	if err != nil {
		return nil, errTool
	}
	tmp, err := os.MkdirTemp("", "fdshell-cli-")
	if err != nil {
		return nil, errLocal
	}
	defer os.RemoveAll(tmp)
	cfg, err := json.Marshal(map[string][]string{"cliPluginsExtraDirs": {q.Tools}})
	if err != nil || os.WriteFile(filepath.Join(tmp, "config.json"), cfg, 0600) != nil {
		return nil, errLocal
	}
	cmd := exec.CommandContext(e.ctx, filepath.Join(q.Tools, "docker.exe"), args...)
	cmd.Dir = tmp
	cmd.Env = []string{"SystemRoot=" + os.Getenv("SystemRoot"), "PATH=" + q.Tools + ";" + filepath.Join(os.Getenv("SystemRoot"), "System32"), "USERPROFILE=" + tmp, "TEMP=" + tmp, "TMP=" + tmp, "DOCKER_CONFIG=" + tmp, "DOCKER_HOST=" + host, "DOCKER_CLI_HINTS=false", "COMPOSE_DISABLE_ENV_FILE=1", "COMPOSE_MENU=false", "NO_COLOR=1"}
	cmd.SysProcAttr = &syscall.SysProcAttr{HideWindow: true, CreationFlags: windows.CREATE_NO_WINDOW}
	cmd.WaitDelay = 2 * time.Second
	var out limitedText
	cmd.Stdout = &out
	if inline {
		cmd.Stdin = strings.NewReader(q.Payload)
	}
	if q.Op == "saveimage" || q.Op == "exportfs" || q.Op == "cpout" {
		if q.Op != "cpout" && !strings.EqualFold(filepath.Ext(q.Local), ".tar") {
			return nil, errLocal
		}
		f, ex := os.CreateTemp(filepath.Dir(q.Local), ".fdshell-*.partial")
		if ex != nil {
			return nil, errLocal
		}
		defer os.Remove(f.Name())
		if q.Op == "cpout" {
			cmd.Stdout = nil
			ex = receiveFile(cmd, f)
		} else {
			cmd.Stdout = f
			ex = cmd.Run()
		}
		closeErr := f.Close()
		if ex != nil {
			return nil, errTool
		}
		if closeErr != nil || os.Link(f.Name(), q.Local) != nil {
			return nil, errLocal
		}
		return []item{}, nil
	}
	if q.Op == "loadimage" {
		f, ex := os.Open(q.Local)
		if ex != nil {
			return nil, errLocal
		}
		defer f.Close()
		if st, ex := f.Stat(); ex != nil || !st.Mode().IsRegular() {
			return nil, errLocal
		}
		cmd.Stdin = f
	}
	if err = cmd.Run(); err != nil {
		return nil, errTool
	}
	if inline && len(out.data) >= 65536 {
		return nil, errSize
	}
	if strings.HasPrefix(q.Op, "compose") && len(out.data) > 0 {
		return []item{{Body: out.data}}, nil
	}
	return []item{}, nil
}
