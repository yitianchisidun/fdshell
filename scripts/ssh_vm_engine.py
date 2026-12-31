"""Optional real Engine fixture. Never bind an Engine port or use the host daemon."""
import hashlib
import io
import tarfile

DIGEST = "6813af07af22b513006ef8c5a06ce9de8e19342274fdd300999ebd11ef5501d9"
START = b"""mount -t cgroup2 none /sys/fs/cgroup
addgroup -S docker
adduser fixture docker
dockerd --host=unix:///var/run/docker.sock --storage-driver=vfs --feature containerd-snapshotter=false --bridge=none --iptables=false --ip6tables=false --ip-masq=false --userland-proxy=false --log-level=error &
until [ -S /var/run/docker.sock ]; do sleep 1; done
until docker version >/dev/null 2>&1; do sleep 1; done
docker import /demo.tar lab/busybox:latest
docker create --name ssh-lab --network none lab/busybox:latest /bin/busybox true
docker version --format 'Engine fixture {{.Server.Version}}'
"""


def install(lab, archive, busybox):
    def put(tar, name, data):
        info = tarfile.TarInfo(name)
        info.mode, info.size = 0o755, len(data)
        tar.addfile(info, io.BytesIO(data))

    pack = lab / "docker-29.10.2.tgz"
    with pack.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != DIGEST:
            raise ValueError("Expected the pinned Docker 29.10.2 lab archive")
    with tarfile.open(pack) as binaries:
        for name in ("dockerd", "docker", "containerd", "containerd-shim-runc-v2", "runc", "docker-init"):
            put(archive, "usr/bin/" + name, binaries.extractfile("docker/" + name).read())
    layers = io.BytesIO()
    with tarfile.open(fileobj=layers, mode="w") as demo:
        put(demo, "bin/busybox", busybox)
    put(archive, "demo.tar", layers.getvalue())
