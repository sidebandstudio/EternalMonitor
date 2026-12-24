"""Stands in for the website and GitHub: one release, and a download that takes a few seconds."""
import hashlib, http.server, json, pathlib, sys, time
setup, news, version, port = pathlib.Path(sys.argv[1]).read_bytes(), json.loads(pathlib.Path(sys.argv[2]).read_text("utf-8")), sys.argv[3], 8765
base, sha = f"http://127.0.0.1:{port}", hashlib.sha256(setup).hexdigest()
url = f"{base}/releases/download/v{version}/EternalMonitor-Setup.exe"
pages = {
    "/latest.json": {"schema": 1, "windows": {"version": version, "installer": url, "sha256": sha, "news": news}},
    f"/repos/sidebandstudio/EternalMonitor/releases/tags/v{version}": {
        "tag_name": f"v{version}", "draft": False, "prerelease": False,
        "body": f"**EternalMonitor-Setup.exe SHA-256:**\n```\n{sha}\n```",
        "assets": [{"name": "EternalMonitor-Setup.exe", "size": len(setup), "browser_download_url": url}]},
}
class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        page = pages.get(self.path)
        data = json.dumps(page).encode() if page else setup if self.path.endswith(".exe") else b""
        self.send_response(200 if data else 404)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        step = max(1, len(data) // 80)
        for at in range(0, len(data), step):
            self.wfile.write(data[at:at + step])
            if len(data) > 1_000_000:
                time.sleep(0.05)
        print(self.path, len(data), flush=True)
http.server.ThreadingHTTPServer(("127.0.0.1", port), Site).serve_forever()
