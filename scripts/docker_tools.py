"""Stage pinned upstream Windows releases for the per-user installer."""
from pathlib import Path
from hashlib import sha256
import sys, io, zipfile, urllib.request

root=Path(__file__).resolve().parents[1]
sources = [
 ("docker.exe","https://download.docker.com/win/static/stable/x86_64/docker-cli_29.10.2.zip","2900a025f479acbfed0ccfe5ef219ada8a8ee166d204e773bafa06c2ccb4a1bf"),
 ("docker-compose.exe","https://github.com/docker/compose/releases/download/v5.8.1/docker-compose-windows-x86_64.exe","7a0e8c884521adfb5dbf7c6250f89172cd7f5cb68ce284c401cc3fe1a116f988"),
 ("docker-buildx.exe","https://github.com/docker/buildx/releases/download/v0.39.1/buildx-v0.39.1.windows-amd64.exe","4a665d2c71f6f87a42313cb8847b8e834e2dfb1626a1b57fcdbaacf41a6c8387"),
]
for name,url,digest in sources:
    dest=root/'bin'/name
    expected="d030583674a72834f08ada170e71cf42339ee5528b93fda65ad939f8b546a50c" if name=="docker.exe" else digest
    if dest.exists() and sha256(dest.read_bytes()).hexdigest()==expected:
        continue
    if '--check' in sys.argv:
        raise SystemExit("Run python scripts/docker_tools.py to stage "+name)
    if len(sys.argv)>1:
        data=(Path(sys.argv[1])/url.split('/')[-1]).read_bytes()
    else:
        with urllib.request.urlopen(url,timeout=180) as response:
            data=response.read()
    if sha256(data).hexdigest()!=digest:
        raise SystemExit("Download digest mismatch for "+name)
    if name=='docker.exe':
        data=zipfile.ZipFile(io.BytesIO(data)).read("bin/docker.exe")
    if sha256(data).hexdigest()!=expected:
        raise SystemExit("Binary digest mismatch for "+name)
    dest.write_bytes(data)
    print("Verified", name)
