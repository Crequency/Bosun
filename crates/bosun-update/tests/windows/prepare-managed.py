"""Prepare trust fixtures before building the two managed-update Sandbox apps."""

import argparse
import importlib.util
import json
import secrets
import shutil
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.x509.oid import ExtendedKeyUsageOID


sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("prepare_feed", Path(__file__).with_name("prepare-feed.py"))
fixtures = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixtures)


def prepare(work):
    private = work / "private"
    feed = work / "input" / "feed"
    metadata = feed / "metadata"
    metadata.mkdir(parents=True)
    (feed / "targets").mkdir()
    private.mkdir()
    now = datetime.now(timezone.utc)
    ca = fixtures.certificate("Bosun Managed Sandbox TLS Root", None, now)
    tls_key, tls_cert = fixtures.certificate("localhost", ExtendedKeyUsageOID.SERVER_AUTH, now, ca)
    secret = secrets.token_hex(16)
    fixtures.export_pfx(feed / "tls.pfx", tls_key, tls_cert, secret)
    (feed / "tls-password.txt").write_text(secret, encoding="ascii")
    (feed / "tls.pem").write_bytes(ca[1].public_bytes(serialization.Encoding.PEM))
    key, signer = fixtures.certificate("Bosun Managed Sandbox Publisher", ExtendedKeyUsageOID.CODE_SIGNING, now)
    secret = secrets.token_hex(16)
    fixtures.export_pfx(private / "signer.pfx", key, signer, secret)
    (private / "signer-password.txt").write_text(secret, encoding="ascii")
    (feed / "signer.cer").write_bytes(signer.public_bytes(serialization.Encoding.DER))
    roles = fixtures.tuf_roles()
    saved = {role: (kid, key.private_bytes_raw().hex(), pub) for role, (kid, key, pub) in roles.items()}
    (private / "tuf.json").write_text(json.dumps({"time": now.isoformat(), "keys": saved}), encoding="ascii")
    fixtures.make_feed(metadata, {}, now, roles)


def sign(work, signtool, file):
    private = work / "private"
    secret = (private / "signer-password.txt").read_text(encoding="ascii").strip()
    result = subprocess.run([signtool, "sign", "/fd", "SHA256", "/f", private / "signer.pfx",
                             "/p", secret, file], capture_output=True)
    if result.returncode:
        raise RuntimeError(f"Signtool exited with code {result.returncode} for {file.name}")


def publish(work, signtool, releases):
    keys = json.loads((work / "private" / "tuf.json").read_text(encoding="ascii"))
    roles = {role: (kid, Ed25519PrivateKey.from_private_bytes(bytes.fromhex(raw)), pub)
             for role, (kid, raw, pub) in keys["keys"].items()}
    feed = work / "input" / "feed"
    entries = {}
    for item in releases:
        version, commit = item.split("=")
        name = f"Bosun-{version}-win64-setup.exe"
        installer = feed / "targets" / name
        shutil.copyfile(work / "output" / name, installer)
        sign(work, signtool, installer)
        content = installer.read_bytes()
        entries[name] = {"length": len(content), "hashes": {"sha256": fixtures.sha256(content)},
                         "custom": {"bosun": {"version": version, "channel": "stable", "commit": commit,
                                              "minWindowsBuild": 17763, "minUpdaterProtocol": 1}}}
    fixtures.make_feed(feed / "metadata", entries, datetime.fromisoformat(keys["time"]), roles)


def main():
    cli = argparse.ArgumentParser()
    cli.add_argument("work", type=Path)
    commands = cli.add_subparsers(dest="command", required=True)
    commands.add_parser("prepare")
    signer = commands.add_parser("sign")
    signer.add_argument("signtool", type=Path)
    signer.add_argument("file", type=Path)
    feed = commands.add_parser("publish")
    feed.add_argument("signtool", type=Path)
    feed.add_argument("releases", nargs=2)
    args = cli.parse_args()
    if args.command == "prepare":
        prepare(args.work)
    elif args.command == "sign":
        sign(args.work, args.signtool, args.file)
    else:
        publish(args.work, args.signtool, args.releases)


if __name__ == "__main__":
    main()
