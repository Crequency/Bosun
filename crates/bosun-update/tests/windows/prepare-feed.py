"""Create a disposable HTTPS and Authenticode test feed from verified release assets."""

import argparse
import hashlib
import json
import secrets
import shutil
import subprocess
from datetime import datetime, timedelta, timezone
from pathlib import Path

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ed25519, rsa
from cryptography.hazmat.primitives.serialization import pkcs12
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def certificate(name, usage, now, issuer=None):
    key = rsa.generate_private_key(public_exponent=65537, key_size=3072)
    subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, name)])
    signer, issuer_subject = (issuer[0], issuer[1].subject) if issuer else (key, subject)
    builder = (x509.CertificateBuilder().subject_name(subject).issuer_name(issuer_subject)
               .public_key(key.public_key()).serial_number(x509.random_serial_number())
               .not_valid_before(now - timedelta(hours=1))
               .not_valid_after(now + timedelta(days=7))
               .add_extension(x509.BasicConstraints(ca=usage is None, path_length=None), critical=True))
    if usage is not None:
        builder = builder.add_extension(x509.ExtendedKeyUsage([usage]), critical=False)
    if usage == ExtendedKeyUsageOID.SERVER_AUTH:
        builder = builder.add_extension(x509.SubjectAlternativeName([x509.DNSName("localhost")]), critical=False)
    return key, builder.sign(signer, hashes.SHA256())


def export_pfx(path, key, cert, password):
    path.write_bytes(pkcs12.serialize_key_and_certificates(
        b"Bosun Sandbox", key, cert, None, serialization.BestAvailableEncryption(password.encode())
    ))


def tuf_roles():
    roles = {}
    for role in ("root", "targets", "snapshot", "timestamp"):
        key = ed25519.Ed25519PrivateKey.generate()
        public = {"keytype": "ed25519", "scheme": "ed25519",
                  "keyval": {"public": key.public_key().public_bytes_raw().hex()}}
        roles[role] = (sha256(canonical(public)), key, public)
    return roles


def make_feed(metadata, entries, now, roles=None):
    if roles is None:
        roles = tuf_roles()
    expires = (now + timedelta(days=3)).strftime("%Y-%m-%dT%H:%M:%SZ")

    def sign(role, **fields):
        kid, key, _ = roles[role]
        body = dict(fields, _type=role, expires=expires, version=1, spec_version="1.0.0")
        return canonical({"signed": body, "signatures": [{"keyid": kid, "sig": key.sign(canonical(body)).hex()}]})

    def reference(role, data):
        return {role + ".json": {"version": 1, "length": len(data), "hashes": {"sha256": sha256(data)}}}

    root = sign("root", consistent_snapshot=False,
                keys={kid: public for kid, _, public in roles.values()},
                roles={role: {"keyids": [kid], "threshold": 1} for role, (kid, _, _) in roles.items()})
    targets = sign("targets", targets=entries)
    snapshot = sign("snapshot", meta=reference("targets", targets))
    timestamp = sign("timestamp", meta=reference("snapshot", snapshot))
    for role, data in (("1.root", root), ("targets", targets), ("snapshot", snapshot), ("timestamp", timestamp)):
        (metadata / (role + ".json")).write_bytes(data)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("assets", type=Path)
    parser.add_argument("feed", type=Path)
    parser.add_argument("signtool", type=Path)
    parser.add_argument("releases", nargs=2, help="version=git_commit for old and new releases")
    args = parser.parse_args()
    metadata = args.feed / "metadata"
    targets = args.feed / "targets"
    metadata.mkdir(parents=True)
    targets.mkdir()
    now = datetime.now(timezone.utc)
    tls_ca = certificate("Bosun Sandbox TLS Root", None, now)
    tls_key, tls_cert = certificate("localhost", ExtendedKeyUsageOID.SERVER_AUTH, now, tls_ca)
    tls_password = secrets.token_hex(16)
    export_pfx(args.feed / "tls.pfx", tls_key, tls_cert, tls_password)
    (args.feed / "tls-password.txt").write_text(tls_password, encoding="ascii")
    (args.feed / "tls.pem").write_bytes(tls_ca[1].public_bytes(serialization.Encoding.PEM))
    signing_key, signing_cert = certificate("Bosun Sandbox Installer", ExtendedKeyUsageOID.CODE_SIGNING, now)
    signer = args.feed / "signer.cer"
    signer.write_bytes(signing_cert.public_bytes(serialization.Encoding.DER))
    (args.feed / "signer-sha256.txt").write_text(sha256(signer.read_bytes()), encoding="ascii")

    pfx = args.feed / "signing.pfx"
    password = secrets.token_hex(16)
    export_pfx(pfx, signing_key, signing_cert, password)
    entries = {}
    try:
        for release in args.releases:
            version, commit = release.split("=")
            name = f"Bosun-{version}-win64-setup.exe"
            manifest = (args.assets / f"Bosun-{version}-win64-SHA256SUMS.txt").read_text(encoding="utf-8-sig")
            expected = {item: digest.lower() for digest, item in (line.split() for line in manifest.splitlines() if line)}
            source = args.assets / name
            if sha256(source.read_bytes()) != expected[name]:
                raise ValueError(f"release SHA-256 mismatch: {name}")
            output = targets / name
            shutil.copyfile(source, output)
            result = subprocess.run([args.signtool, "sign", "/fd", "SHA256", "/f", pfx, "/p", password, output],
                                    capture_output=True)
            if result.returncode:
                raise RuntimeError(f"Signtool failed for {name} with exit code {result.returncode}")
            installer = output.read_bytes()
            entries[name] = {"length": len(installer), "hashes": {"sha256": sha256(installer)},
                             "custom": {"bosun": {"version": version, "channel": "stable", "commit": commit,
                                                  "minWindowsBuild": 17763, "minUpdaterProtocol": 1}}}
    finally:
        pfx.unlink()
    make_feed(metadata, entries, now)


if __name__ == "__main__":
    main()
