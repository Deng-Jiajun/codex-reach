"""Check the packaged service's versioned HTTP routes without a running desktop."""
from contextlib import closing
import hashlib
import http.client
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import uuid

root = Path(__file__).resolve().parents[1]
manifest = json.loads((root / "package.json").read_text(encoding="utf-8"))
version = manifest["version"]
binary = Path(sys.argv[1]).resolve()
apk = binary.with_name(f"Codex-Reach-{version}.apk")
if "--with-apk" in sys.argv:
    assert apk.is_file() and apk.stat().st_size > 0

with tempfile.TemporaryDirectory() as directory:
    home = Path(directory)
    config = {"serverId": "fixture", "callerThreadId": str(uuid.uuid4()), "apiKey": "fixture",
              "appToolsPipe": r"\\.\pipe\reach-api-test-" + uuid.uuid4().hex, "listen": ["127.0.0.1:0"]}
    (home / "server.json").write_text(json.dumps(config), encoding="utf-8")
    process = subprocess.Popen([binary], env={**os.environ, "CODEX_REACH_HOME": directory},
                               stdout=subprocess.PIPE, encoding="utf-8")
    try:
        address = process.stdout.readline().strip().removeprefix("Codex Reach listening on http://")
        assert address.startswith("127.0.0.1:"), address

        def response(method, path, data=None, key="fixture", headers=None):
            connection = http.client.HTTPConnection(address, timeout=5)
            try:
                connection.request(method, path, json.dumps(data) if data is not None else None,
                                   {"Authorization": "Bearer " + key, "Content-Type": "application/json", **(headers or {})})
                reply = connection.getresponse()
                return reply.status, reply.read(), reply.headers
            finally:
                connection.close()

        def request(*args, **kwargs):
            return response(*args, **kwargs)[:2]

        def check_resume(path, original):
            offset = len(original) // 3
            status, data, headers = response("GET", path, headers={"Range": f"bytes={offset}-", "Accept-Encoding": "identity"})
            assert status == 206 and data == original[offset:]
            assert headers["Content-Range"] == f"bytes {offset}-{len(original) - 1}/{len(original)}"
            assert headers["Content-Encoding"] is None

        base = "/api/" + version
        status, payload = request("GET", "/api/old/status")
        info = json.loads(payload)
        assert status == 412 and info["version"] == version
        assert info["androidVersionCode"] == manifest["androidVersionCode"]
        assert request("GET", "/api/old/status", key="invalid")[0] == 401
        assert request("GET", base + "/android.apk", key="invalid")[0] == 401
        assert request("GET", "/api/old/android.apk")[0] == 412
        assert request("GET", "/" + apk.name)[0] == 404
        status, payload = request("GET", base + "/android.apk")
        if apk.is_file():
            assert status == 200 and payload == apk.read_bytes()
            assert info["apk"] == {"bytes": len(payload), "sha256": hashlib.sha256(payload).hexdigest()}
            check_resume(base + "/android.apk", payload)
            assert request("POST", base + "/android.apk", {})[0] == 405
            print("Authenticated APK download, size, hash and static isolation verified")
        else:
            assert status == 404 and "apk" not in info
        sample = home / "resume.txt"
        for content in (b"abc" * 50000, b"xyz" * 50000, b""):
            sample.write_bytes(content)
            status, data = request("POST", base + "/files/read", {"path": str(sample)})
            assert status == 200
            url = json.loads(data)["prefix"] + sample.name
            status, data, headers = response("HEAD", url + "?download=1", headers={"Accept-Encoding": "identity"})
            assert status == 200 and data == b""
            assert headers["X-Reach-Sha256"] == hashlib.sha256(content).hexdigest()
            assert int(headers["Content-Length"]) == len(content)
            assert response("HEAD", url)[2]["X-Reach-Sha256"] is None
            if content:
                check_resume(url + "?download=1", content)
        print("Reader save identity, replacement, empty file and byte ranges verified")

        upload = {"id": str(uuid.uuid4()), "name": "sample.txt", "size": 0}
        for prefix in ("/api", "/api/0.6.10-preview", "/api/0.6.11-preview"):
            for method, path, body in (("GET", "/status", None), ("POST", "/uploads", upload)):
                status, payload = request(method, prefix + path, body)
                assert status == 412 and "同步更新" in json.loads(payload)["error"], (prefix, status)
        assert request("POST", base + "/uploads", upload, key="invalid")[0] == 401
        with closing(sqlite3.connect(home / "uploads" / ".uploads.db")) as db:
            assert db.execute("SELECT count(*) FROM uploads").fetchone() == (0,)
        status, payload = request("POST", base + "/uploads", upload)
        assert status == 200 and json.loads(payload)["id"] == upload["id"], status
        assert request("GET", base + "/uploads/" + upload["id"])[0] == 200
        for old_path in ("/files/upload", "/files/preview"):
            assert request("POST", base + old_path, {})[0] == 404
        assert request("POST", base + "/threads/test/approval", {"policy": "never"})[0] == 422
        create = {"requestId": str(uuid.uuid4()), "prompt": "first message"}
        assert request("POST", base + "/threads", create)[0] == 422
        assert request("POST", base + "/threads", dict(create, permissionMode="unknown"))[0] == 400
        assert request("POST", base + "/threads", dict(create, permissionMode="full", prompt=""))[0] == 400
    finally:
        process.terminate()
        process.wait(timeout=10)
        process.stdout.close()
print("Matching, missing and mismatched API versions verified")
