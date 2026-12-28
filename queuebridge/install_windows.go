package main

import (
	"bufio"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"

	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/registry"
)

type installPlan struct {
	Current, Version, Digest, Language string
	Size                               int64
}

func (p installPlan) message(zh, tw, ja, en string) string {
	switch p.Language {
	case "Simplified":
		return zh
	case "Traditional":
		return tw
	case "Japanese":
		return ja
	default:
		return en
	}
}

func (p installPlan) valid() bool {
	if p.Size < 1 || p.Size > maxInstaller || len(p.Digest) != 64 {
		return false
	}
	if _, err := hex.DecodeString(p.Digest); err != nil {
		return false
	}
	old, next := stableTag.FindStringSubmatch(p.Current), stableTag.FindStringSubmatch(p.Version)
	if old == nil || next == nil || p.Current[0] == 'v' || p.Version[0] == 'v' {
		return false
	}
	for i := 1; i <= 3; i++ {
		a, _ := strconv.Atoi(old[i])
		b, _ := strconv.Atoi(next[i])
		if a != b {
			return b > a
		}
	}
	return false
}

func installedApp(version string) string {
	key, err := registry.OpenKey(registry.CURRENT_USER, "Software\\fdshell\\Installer", registry.QUERY_VALUE|registry.WOW64_64KEY)
	if err != nil {
		return ""
	}
	defer key.Close()
	v, _, err := key.GetStringValue("Version")
	if err != nil || v != version {
		return ""
	}
	dir, _, err := key.GetStringValue("Path")
	if err != nil || !filepath.IsAbs(dir) || strings.HasPrefix(dir, "\\\\") {
		return ""
	}
	return filepath.Join(dir, "fdshell.exe")
}

// Acquire our own read lock before the desktop releases its verified handle.
// Only the fixed cache file can be passed to Windows Installer.
func (p installPlan) lock() (*os.File, error) {
	dir, err := os.UserCacheDir()
	if err != nil || !p.valid() {
		return nil, os.ErrInvalid
	}
	path := filepath.Join(dir, "fdshell", "updates", "fdshell-"+p.Version+"-x64.msi")
	name, err := windows.UTF16PtrFromString(path)
	if err != nil {
		return nil, err
	}
	h, err := windows.CreateFile(name, windows.GENERIC_READ, windows.FILE_SHARE_READ, nil, windows.OPEN_EXISTING, windows.FILE_FLAG_OPEN_REPARSE_POINT|windows.FILE_FLAG_SEQUENTIAL_SCAN, 0)
	if err != nil {
		return nil, err
	}
	f := os.NewFile(uintptr(h), path)
	digest := sha256.New()
	n, err := io.Copy(digest, io.LimitReader(f, p.Size+1))
	if err != nil || n != p.Size || hex.EncodeToString(digest.Sum(nil)) != p.Digest {
		f.Close()
		return nil, errDigest
	}
	return f, nil
}

// Pin the actual parent process, not a PID supplied in the request.
func desktopParent(app string) (windows.Handle, error) {
	if app == "" {
		return 0, os.ErrInvalid
	}
	h, err := windows.OpenProcess(windows.SYNCHRONIZE|windows.PROCESS_QUERY_LIMITED_INFORMATION, false, uint32(os.Getppid()))
	if err != nil {
		return 0, err
	}
	path := make([]uint16, 32768)
	n := uint32(len(path))
	if windows.QueryFullProcessImageName(h, 0, &path[0], &n) != nil || !strings.EqualFold(windows.UTF16ToString(path[:n]), app) {
		windows.CloseHandle(h)
		return 0, os.ErrInvalid
	}
	return h, nil
}

func installUpdate(in io.Reader, out io.Writer) {
	lines := bufio.NewScanner(io.LimitReader(in, 1024))
	var p installPlan
	if !lines.Scan() || json.Unmarshal(lines.Bytes(), &p) != nil || !p.valid() {
		fmt.Fprintln(out, "invalid")
		return
	}
	app := installedApp(p.Current)
	parent, err := desktopParent(app)
	if err != nil {
		fmt.Fprintln(out, "portable")
		return
	}
	defer windows.CloseHandle(parent)
	msi, err := p.lock()
	if err != nil {
		fmt.Fprintln(out, "digest")
		return
	}
	defer msi.Close()
	// An aborted close, a killed desktop or a dropped pipe is not consent.
	if _, err = fmt.Fprintln(out, "ready"); err != nil || !lines.Scan() || lines.Text() != "commit" {
		return
	}
	if err = p.apply(parent, app, msi.Name()); err != nil {
		text, _ := windows.UTF16PtrFromString(err.Error())
		title, _ := windows.UTF16PtrFromString("fdshell · " + p.Version)
		_, _ = windows.MessageBox(0, text, title, windows.MB_ICONWARNING|windows.MB_SETFOREGROUND)
	}
}

func (p installPlan) apply(parent windows.Handle, app, path string) error {
	wait, err := windows.WaitForSingleObject(parent, 90000)
	var code uint32
	if err != nil || wait != windows.WAIT_OBJECT_0 || windows.GetExitCodeProcess(parent, &code) != nil || code != 0 {
		return errors.New(p.message(
			"fdshell 未正常退出，已取消安装。", "fdshell 未正常結束，已取消安裝。",
			"fdshell が正常に終了しなかったため、インストールを中止しました。", "Installation canceled because fdshell did not exit normally."))
	}
	system, err := windows.GetSystemDirectory()
	if err != nil || app == "" || installedApp(p.Current) != app {
		return errors.New(p.message(
			"安装目录或版本已变更，请重新打开 fdshell 检查更新。", "安裝目錄或版本已變更，請重新開啟 fdshell 檢查更新。",
			"インストール先またはバージョンが変更されました。fdshell を再度開いて更新を確認してください。", "The installed version or folder changed. Reopen fdshell and check for updates."))
	}
	cmd := exec.Command(filepath.Join(system, "msiexec.exe"), "/i", path, "/passive", "/norestart")
	cmd.Dir = system
	if err = cmd.Run(); err != nil {
		if cmd.ProcessState == nil {
			return errors.New(p.message(
				"无法启动 Windows Installer，请手动运行安装包。", "無法啟動 Windows Installer，請手動執行安裝程式。",
				"Windows Installer を起動できません。インストーラーを手動で実行してください。", "Windows Installer could not start. Run the installer manually."))
		}
		switch code := cmd.ProcessState.ExitCode(); code {
		case 3010:
			return errors.New(p.message(
				"安装完成，请重启系统后打开 fdshell。", "安裝完成，請重新啟動系統後開啟 fdshell。",
				"インストール完了。Windows を再起動してから fdshell を開いてください。", "Update installed. Restart Windows before opening fdshell."))
		case 1618:
			return errors.New(p.message(
				"另一项安装正在进行，请稍后重试（1618）。", "另一項安裝正在進行，請稍後重試（1618）。",
				"他のインストールが進行中です。後でもう一度お試しください（1618）。", "Another installation is in progress. Try again later (1618)."))
		default:
			return fmt.Errorf("Windows Installer (%d)\n%s\n%s", code, p.message("安装未完成，请手动重试。", "安裝未完成，請手動重試。", "インストールできませんでした。手動で再試行してください。", "Installation failed. Try again manually."), path)
		}
	}
	if installedApp(p.Version) != app {
		return errors.New(p.message(
			"无法确认新版本，未自动启动。请在系统中检查安装结果。", "無法確認新版本，未自動開啟。請在系統中檢查安裝結果。",
			"新しいバージョンを確認できません。Windows でインストール結果を確認してください。", "The new version could not be verified. Check the installation in Windows."))
	}
	reopen := exec.Command(app)
	reopen.Dir = filepath.Dir(app)
	if err = reopen.Start(); err != nil {
		return errors.New(p.message(
			"安装完成，请手动打开 fdshell。", "安裝完成，請手動開啟 fdshell。",
			"インストールが完了しました。fdshell を手動で開いてください。", "Update installed. Open fdshell manually."))
	}
	return reopen.Process.Release()
}
