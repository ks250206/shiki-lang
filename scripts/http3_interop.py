"""Run examples/http3.shiki against a local, independent aioquic peer."""

import asyncio
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

from aioquic.asyncio import QuicConnectionProtocol
from aioquic.asyncio.server import QuicServer
from aioquic.h3.connection import H3Connection
from aioquic.h3.events import DataReceived, HeadersReceived
from aioquic.quic.configuration import QuicConfiguration
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec


NAME = "sensor.test"
SOURCE = Path(__file__).resolve().parents[1] / "examples" / "http3.shiki"


def credentials():
    key = ec.generate_private_key(ec.SECP256R1())
    owner = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, NAME)])
    now = datetime.now(timezone.utc)
    cert = (x509.CertificateBuilder()
            .subject_name(owner).issuer_name(owner).public_key(key.public_key())
            .serial_number(x509.random_serial_number())
            .not_valid_before(now - timedelta(minutes=1))
            .not_valid_after(now + timedelta(minutes=5))
            .add_extension(x509.SubjectAlternativeName([x509.DNSName(NAME)]), False)
            .sign(key, hashes.SHA256()))
    return key, cert


class Sensor(QuicConnectionProtocol):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.http = H3Connection(self._quic)
        self.headers = []
        self.body = bytearray()

    def quic_event_received(self, event):
        for part in self.http.handle_event(event):
            if isinstance(part, HeadersReceived):
                self.headers = part.headers
            elif isinstance(part, DataReceived):
                self.body.extend(part.data)
            else:
                continue
            if part.stream_ended:
                fields = dict(self.headers)
                tags = [v for k, v in self.headers if k == b"x-sample"]
                valid = (fields.get(b":method") == b"POST"
                         and fields.get(b":path") == b"/samples?n=2"
                         and tags == [b"first", b"second"]
                         and self.body == bytes([0, 128, 255]))
                self.http.send_headers(part.stream_id, [
                    (b":status", b"404" if valid else b"400"),
                    (b"x-tag", b"first"), (b"x-tag", b"second"),
                ])
                self.http.send_data(part.stream_id, bytes([255, 0]), end_stream=True)


async def main(cli):
    key, cert = credentials()
    config = QuicConfiguration(is_client=False, alpn_protocols=["h3"],
                               certificate=cert, private_key=key)
    transport, server = await asyncio.get_running_loop().create_datagram_endpoint(
        lambda: QuicServer(configuration=config, create_protocol=Sensor),
        local_addr=("127.0.0.1", 0))
    try:
        address = "127.0.0.1:" + str(transport.get_extra_info("sockname")[1])
        policy = {"network": [address], "http3": [address], "tls": [{
            "name": NAME, "address": address,
            "ca_der": list(cert.public_bytes(serialization.Encoding.DER)),
        }]}
        with TemporaryDirectory() as work:
            source, grants = Path(work) / "client.shiki", Path(work) / "policy.json"
            source.write_text(SOURCE.read_text().replace("127.0.0.1:4433", address))
            grants.write_text(json.dumps(policy))
            process = await asyncio.create_subprocess_exec(
                cli, "run", source, "--policy", grants, stdout=asyncio.subprocess.PIPE)
            try:
                output, _ = await asyncio.wait_for(process.communicate(), 15)
            finally:
                if process.returncode is None:
                    process.kill()
                    await process.wait()
            expected = b'Ok((404, [("x-tag", "first"), ("x-tag", "second")], [255, 0]))'
            if process.returncode or output.strip() != expected:
                raise SystemExit(f"unexpected Shiki response: {output!r}")
            print(output.decode().strip())
    finally:
        server.close()


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: http3_interop.py PATH_TO_SHIKI")
    asyncio.run(main(sys.argv[1]))
