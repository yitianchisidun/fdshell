"""Build the SSH fixture in a throwaway initramfs using the existing Alpine Docker lab."""
import gzip
import io
from pathlib import Path
import subprocess
import tarfile


REPO = "https://dl-cdn.alpinelinux.org/alpine/v3.23/main/x86_64"
PACKAGES = ("openssh-keygen", "openssh-server-common", "openssh-server", "openssh-sftp-server")
SSHD = b"""ListenAddress 10.0.2.15
Port 22
PermitRootLogin no
HostKey /etc/ssh/ssh_host_ed25519_key
AllowUsers fixture
PermitEmptyPasswords no
PasswordAuthentication no
PubkeyAuthentication yes
KbdInteractiveAuthentication no
StrictModes yes
DisableForwarding yes
PermitTunnel no
X11Forwarding no
PermitUserEnvironment no
MaxAuthTries 3
LoginGraceTime 20
Subsystem sftp /usr/lib/ssh/sftp-server
"""
FAKE_ENGINE = b"""# An isolated fake Engine behind the real SSH transport. No socket or daemon.
cat >/usr/bin/docker <<'END_ENGINE'
#!/bin/sh
test "$*" = "--host=unix:///var/run/docker.sock system dial-stdio" || exit 7
IFS= read -r method || exit 1
while IFS= read -r line; do
    [ "${#line}" -le 1 ] && break
done
case "$method" in
    'GET /version '*) result='{"ApiVersion":"1.48","MinAPIVersion":"1.41"}' ;;
    'GET /v1.48/containers/json?all=1 '*) result='[{"Id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","Names":["/ssh-lab"],"Image":"fixture","State":"running"}]' ;;
    *) exit 1 ;;
esac
printf 'HTTP/1.1 200 OK\\r\\nContent-Length: %s\\r\\nConnection: close\\r\\n\\r\\n%s' "${#result}" "$result"
END_ENGINE
chmod 755 /usr/bin/docker
"""
BOOT = b"""#!/bin/sh
set -e
export HOME=/root PATH=/bin:/sbin:/usr/bin:/usr/sbin
mkdir -p /proc /sys /dev /tmp /var /run /root
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev
mkdir -p /dev/pts /dev/shm
mount -t devpts devpts /dev/pts
mount -t tmpfs tmpfs /dev/shm
hostname alpine-ssh
echo /audit-repo >/offline
apk --no-network --repositories-file /offline verify /audit-repo/x86_64/*.apk /audit-kernel.apk
apk --no-network --repositories-file /offline add openssh-server openssh-sftp-server
insmod /e1000.ko
ip link set lo up
ip link set eth0 up
ip addr add 10.0.2.15/24 dev eth0
adduser -D -u 1044 -s /bin/ash fixture
# Allow public-key login on an unlocked account. Password authentication is disabled.
echo "fixture:$(head -c 32 /dev/urandom | base64)" | chpasswd -c sha512
mkdir -p /home/fixture/.ssh
mv /authorized /home/fixture/.ssh/authorized_keys
echo "Synthetic SSH host" > /home/fixture/README.md
dd if=/dev/zero bs=1024 count=96 2>/dev/null | tr '\\000' x > /home/fixture/check.log.1
echo "last record" >> /home/fixture/check.log.1
ln -s /home/fixture/check.log.1 /home/fixture/link.log
chmod 0700 /home/fixture /home/fixture/.ssh
chown -R fixture:fixture /home/fixture
# ENGINE_SETUP
ssh-keygen -q -t ed25519 -f /etc/ssh/ssh_host_ed25519_key -N "" -C audit
cat /etc/ssh/ssh_host_ed25519_key.pub
/usr/sbin/sshd -t -f /audit.conf
test -x /usr/lib/ssh/sftp-server
exec /usr/sbin/sshd -D -e -f /audit.conf
"""
INIT = b"""#!/bin/sh
set -e
/bin/busybox mkdir /new
/bin/busybox mount -t tmpfs -o size=680m tmpfs /new
/bin/busybox tar -xzf /alpine.tar.gz -C /new
/bin/busybox tar -xf /audit.tar -C /new
exec /bin/busybox switch_root /new /run-audit
"""


def packages(folder):
    """Download only over TLS. The guest must verify both APKs and index before use."""
    files = ["APKINDEX.tar.gz"] + [f"{name}-10.2_p1-r2.apk" for name in PACKAGES]
    for name in files:
        path = folder / name
        subprocess.run(["curl.exe", "-fsS", "--max-time", "30", "--retry", "2",
                        "-o", str(path), f"{REPO}/{name}"], check=True)
        yield path


def build_image(lab, root, python_packages=None, editor_packages=None, engine=False):
    folder = editor_packages or python_packages
    if folder is None:
        files = list(packages(root))
        boot = BOOT
    else:
        # Use one Alpine repository snapshot. Verify signatures inside the
        # disposable guest before installing anything. Never run a host APK.
        files = [folder / "APKINDEX.tar.gz", *sorted(folder.glob("*.apk"))]
        if not 2 <= len(files) <= 65 or any(
            not p.is_file() or p.is_symlink() for p in files
        ) or sum(p.stat().st_size for p in files) > 128 * 1024 * 1024:
            raise ValueError("Expected an Alpine index and a bounded directory of test APKs")
        ssh = b"add openssh-server openssh-sftp-server"
        extras = b" vim less" if editor_packages else b" python3"
        boot = BOOT.replace(ssh, ssh + extras)
    kernel = lab / "linux-virt-6.18.71-r0.apk"
    alpine = lab / "alpine-minirootfs-3.23.8-x86_64.tar.gz"
    with tarfile.open(lab / "busybox-static-1.37.0-r34.apk", ignore_zeros=True) as base:
        busybox = base.extractfile("bin/busybox.static").read()
    with tarfile.open(kernel, ignore_zeros=True) as archive:
        driver = next(name for name in archive.getnames() if name.endswith("/e1000.ko.gz"))
        network = gzip.decompress(archive.extractfile(driver).read())
    bundle = io.BytesIO()
    with tarfile.open(fileobj=bundle, mode="w") as archive:
        if engine:
            import ssh_vm_engine
            ssh_vm_engine.install(lab, archive, busybox)
        boot = boot.replace(b"# ENGINE_SETUP", ssh_vm_engine.START if engine else FAKE_ENGINE)
        for path in files:
            archive.add(path, arcname="audit-repo/x86_64/" + path.name)
        archive.add(kernel, arcname="audit-kernel.apk")
        for name, data in [("audit.conf", SSHD), ("run-audit", boot), ("e1000.ko", network),
                           ("authorized", (root / "identity.pub").read_bytes())]:
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mode = 0o755 if name == "run-audit" else 0o600
            archive.addfile(info, io.BytesIO(data))
    # Linux initramfs uses the newc format with four-byte alignment.
    with (root / "ssh.initrd").open("xb") as output:
        def emit(data):
            output.write(data)
            output.write(b"\0" * (-output.tell() % 4))

        def file(index, name, mode, data=b"", device=(0, 0)):
            fields = [index, mode, 0, 0, 1, 0, len(data), 0, 0, *device, len(name) + 1, 0]
            emit(b"070701" + b"".join(b"%08x" % i for i in fields) + name.encode() + b"\0")
            emit(data)

        file(1, "dev", 0o40755)
        file(2, "dev/console", 0o20600, device=(5, 1))
        file(3, "bin", 0o40755)
        file(4, "bin/busybox", 0o100755, busybox)
        file(5, "bin/sh", 0o120777, b"busybox")
        file(6, "alpine.tar.gz", 0o100600, alpine.read_bytes())
        file(7, "audit.tar", 0o100600, bundle.getvalue())
        file(8, "init", 0o100755, INIT)
        file(9, "TRAILER!!!", 0)
    # The separate kernel package replaces the repository index in apk verify.
    return len(files)
