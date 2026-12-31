"""Offer the real CI APK and a mismatched version for the emulator's update checks."""
import hashlib
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import sys
import time

manifest = json.loads(Path("package.json").read_text(encoding="utf-8"))
version = manifest["version"]
code = manifest["androidVersionCode"]
apk = Path(sys.argv[1]).read_bytes()
info = {"bytes": len(apk), "sha256": hashlib.sha256(apk).hexdigest()}
future = "9.9.9-preview"


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.headers.get("Authorization") != "Bearer fixture":
            self.send_error(401)
            return
        if self.path == f"/api/{version}/status":
            body = json.dumps({"error": "VERSION_MISMATCH", "version": future,
                               "androidVersionCode": code + 1, "apk": info}).encode()
            self.send_response(412)
            self.send_header("Content-Type", "application/json")
        elif self.path in (f"/api/{future}/android.apk", f"/api/{version}/android.apk"):
            body = apk
            if "Range" in self.headers:
                offset = len(apk) // 2
                if (self.path != f"/api/{future}/android.apk" or self.headers["Range"] != f"bytes={offset}-"
                        or self.headers.get("Accept-Encoding") != "identity"):
                    self.send_error(416)
                    return
                body = apk[offset:]
                self.send_response(206)
                self.send_header("Content-Range", f"bytes {offset}-{len(apk) - 1}/{len(apk)}")
            else:
                self.send_response(200)
            self.send_header("Content-Type", "application/vnd.android.package-archive")
        else:
            self.send_error(404)
            return
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if self.path == f"/api/{future}/android.apk" and "Range" not in self.headers:
            # Leave enough time to observe progress, then drop the connection mid-APK.
            self.wfile.write(body[:len(body) // 2])
            self.wfile.flush()
            time.sleep(2)
            self.close_connection = True
            return
        self.wfile.write(body)


ThreadingHTTPServer(("127.0.0.1", 4321), Handler).serve_forever()
