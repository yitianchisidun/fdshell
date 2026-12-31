"""Integration fixture. Pass an extracted Mosquitto 2.1 executable, never a live endpoint."""
import datetime as dt
import ipaddress
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.x509.oid import NameOID


def certificates(directory):
    issuer = None
    ca_key = None
    for role in ("ca", "server", "client"):
        key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
        subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, role)])
        now = dt.datetime.now(dt.timezone.utc)
        builder = (
            x509.CertificateBuilder().subject_name(subject).issuer_name(issuer or subject)
            .public_key(key.public_key()).serial_number(x509.random_serial_number())
            .not_valid_before(now - dt.timedelta(minutes=5))
            .not_valid_after(now + dt.timedelta(days=1))
            .add_extension(x509.BasicConstraints(ca=role == "ca", path_length=None), True)
        )
        if role == "server":
            san = x509.SubjectAlternativeName([x509.IPAddress(ipaddress.ip_address("127.0.0.1"))])
            builder = builder.add_extension(san, False)
            (directory / "key.pem").write_bytes(key.private_bytes(
                serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()
            ))
        cert = builder.sign(ca_key or key, hashes.SHA256())
        (directory / (role + ".pem")).write_bytes(cert.public_bytes(serialization.Encoding.PEM))
        if role == "ca":
            issuer, ca_key = subject, key
        if role == "client":
            (directory / "identity.pem").write_bytes(cert.public_bytes(serialization.Encoding.PEM) +
                key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
                                  serialization.NoEncryption()))


def main():
    exe = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        certificates(directory)
        holds = [socket.socket() for _ in range(8)]
        for hold in holds:
            hold.bind(("127.0.0.1", 0))
        ports = [str(s.getsockname()[1]) for s in holds]
        (directory / "history.acl").write_text(
            "topic readwrite sys/#\ntopic readwrite thing/#\n", encoding="ascii")
        config = "per_listener_settings true\n"
        for i, port in enumerate(ports):
            config += f"listener {port} 127.0.0.1\n"
            config += "allow_anonymous false\n" if i == 4 else "allow_anonymous true\n"
            if i == 7:
                config += "acl_file history.acl\n"
            if i in (1, 3, 6):
                config += "protocol websockets\n"
            if i in (2, 3, 5, 6):
                config += "certfile server.pem\nkeyfile key.pem\n"
            if i in (5, 6):
                config += "cafile ca.pem\nrequire_certificate true\n"
        (directory / "test.conf").write_text(config, encoding="ascii")
        for hold in holds:
            hold.close()
        with subprocess.Popen([exe, "-c", "test.conf"], cwd=tmp,
                              stderr=subprocess.PIPE, stdout=subprocess.DEVNULL) as broker:
            try:
                for _ in range(100):
                    if broker.poll() is not None:
                        raise RuntimeError("Mosquitto stopped")
                    try:
                        with socket.create_connection(("127.0.0.1", int(ports[0])), timeout=.1):
                            break
                    except OSError:
                        time.sleep(.05)
                env = dict(os.environ, FDSHELL_MQTT_PORTS=",".join(ports[:7]),
                           FDSHELL_MQTT_HISTORY_PORT=ports[7],
                           FDSHELL_TEST_CA=str(directory / "ca.pem"))
                env.setdefault("FDSHELL_SERVICE_SHOTS", str(directory))
                subprocess.run(["cargo", "test", "--locked", "-p", "fdshell-app",
                                "--bin", "fdshell-app", "--", "--ignored", "--nocapture",
                                "mqtt::tests::local_broker", "messages::tests::local_broker",
                                "messages::rpc_lab::isolated_mqtt_rpc",
                                "sql_lab::local_broker_plain_rpc",
                                "queues::lab::local_broker_pointer_roundtrip",
                                "queues::lab::visual::local_broker_history"],
                               env=env, check=True)
            finally:
                broker.terminate()
                _, err = broker.communicate(timeout=5)
                if sys.exc_info()[0]:
                    print(err.decode(errors="replace")[-1500:])


if __name__ == "__main__":
    main()
