# Cross-Device Sync Server Guide

ReVLC's **Cross-Device Sync** add-on (`addons/cross-device-sync.lua`) lets you synchronize watch history (resume positions, watched state, timestamps) and saved playlists across macOS, Windows, and Linux using a server you control.

No central ReVLC cloud account is required or used. You point ReVLC at either:

1. A **REST JSON endpoint** (e.g., a tiny Node.js or Python script on your Raspberry Pi, NAS, or VPS), or
2. A **WebDAV JSON file** (Nextcloud, OwnCloud, Caddy WebDAV, `rclone serve webdav`, etc.).

---

## Protocol Specification

### Endpoints and Methods

#### 1. REST JSON Mode (default)

Configure a single URL such as `https://sync.example.com/revlc` and an optional Bearer token.

| Action | Method | Headers | Expected Response |
| --- | --- | --- | --- |
| Pull snapshot | `GET <url>` | `Accept: application/json`, optional `Authorization: Bearer <token>` | `200 OK` with JSON snapshot, or `404 Not Found` (treated cleanly as an empty initial state) |
| Push snapshot | `PUT <url>` (or `POST <url>` in Settings) | `Content-Type: application/json`, optional `Authorization: Bearer <token>` | Any `2xx` (`200`, `201`, or `204`) |

#### 2. WebDAV JSON File Mode

Configure the direct URL to a JSON file on your WebDAV server, such as:

```text
https://cloud.example.com/remote.php/dav/files/alice/revlc-sync.json
```

| Action | Method | Headers | Expected Response |
| --- | --- | --- | --- |
| Pull file | `GET <file-url>` | `Accept: application/json`, `Authorization: Basic ...` (or `Bearer ...`) | `200 OK` with JSON (or empty file), or `404 Not Found` before first upload |
| Save file | `PUT <file-url>` | `Content-Type: application/json`, `Authorization: Basic ...` (or `Bearer ...`) | `200 OK`, `201 Created`, or `204 No Content` |

Make sure the parent directory exists on your WebDAV server before the first sync (otherwise WebDAV returns `409 Conflict`).

---

## JSON Snapshot Schema (`version: 1`)

```json
{
  "version": 1,
  "updated": 1735430400,
  "device": "Living Room Mac",
  "history": [
    {
      "uri": "file:///Users/alice/Movies/Example.mkv",
      "title": "Example",
      "position": 1842.5,
      "length": 5400.0,
      "updated": 1735430395,
      "finished": false
    }
  ],
  "playlists": [
    {
      "id": "550e8400-e29b-41d4-a716-446655440000",
      "name": "Weekend Watchlist",
      "updated": 1735429000,
      "items": [
        {
          "uri": "https://example.com/stream.m3u8",
          "title": "Documentary"
        }
      ]
    }
  ]
}
```

### Field Reference

- `version` (integer): Schema version (`1`).
- `updated` (integer): Unix timestamp (seconds) when the snapshot was written.
- `device` (string): Name of the device that wrote the snapshot.
- `history` (array): Watch history entries (capped at 200 most recent items):
  - `uri` (string): Media URI (`file://...`, `https://...`, etc.).
  - `title` (string): Display title.
  - `position` (number): Playback position in **seconds**.
  - `length` (number): Media duration in **seconds** (`0` if unknown).
  - `updated` (integer): Last update timestamp in **Unix seconds**.
  - `finished` (boolean): Whether the item was watched to completion.
- `playlists` (array): Saved playlists:
  - `id` (string): Stable playlist ID.
  - `name` (string): Playlist name.
  - `updated` (integer): Last update timestamp in **Unix seconds**.
  - `items` (array): Ordered list of `{ "uri": string, "title": string }`.

### Merge Semantics

ReVLC performs a **pull -> deterministic last-write-wins merge -> conditional push** on every sync:

1. Pulls the remote snapshot (`404` or empty body = empty initial state).
2. Matches local files across macOS, Windows, and Linux by normalized unique filename basename (falling back to exact URI when ambiguous or for network streams).
3. Chooses the newer `updated` timestamp per history entry and per playlist (breaking ties deterministically in favor of finished state / further progress so paused older sessions do not clobber newer playback).
4. Applies remote updates locally and only uploads back to the server when local data is newer or the remote state differs.
5. If a device disables syncing watch history or playlists, the disabled section on the server is preserved untouched rather than overwritten.

---

## Minimal Self-Hosted Servers (1-Minute Setup)

Both servers below have **zero third-party dependencies**, enforce a constant-time Bearer token check, limit request size (5 MB), and write atomically so crashes never corrupt your sync file.

Generate a strong token first:

```bash
openssl rand -hex 32
```

### Option A: Node.js (`sync-server.mjs`)

Requires Node.js 18+.

```javascript
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";

const PORT = Number(process.env.PORT || 8787);
const HOST = process.env.HOST || "127.0.0.1";
const DATA_FILE = path.resolve(process.env.SYNC_FILE || "./revlc-sync.json");
const TOKEN = process.env.SYNC_TOKEN || "";
const MAX_BYTES = 5 * 1024 * 1024;

function authorized(req) {
  if (!TOKEN) return true;
  const expected = Buffer.from(`Bearer ${TOKEN}`);
  const actual = Buffer.from(req.headers.authorization || "");
  return expected.length === actual.length && crypto.timingSafeEqual(expected, actual);
}

http.createServer((req, res) => {
  if (!authorized(req)) return res.writeHead(401).end("Unauthorized");
  if (req.url !== "/sync" && req.url !== "/revlc") return res.writeHead(404).end("Not found");

  if (req.method === "GET") {
    if (!fs.existsSync(DATA_FILE)) return res.writeHead(404).end("Not found");
    res.writeHead(200, { "Content-Type": "application/json" });
    return fs.createReadStream(DATA_FILE).pipe(res);
  }

  if (req.method === "PUT" || req.method === "POST") {
    const chunks = [];
    let size = 0;
    req.on("data", (c) => {
      size += c.length;
      if (size > MAX_BYTES) { res.writeHead(413).end("Too large"); req.destroy(); }
      else chunks.push(c);
    });
    req.on("end", () => {
      try {
        const raw = Buffer.concat(chunks).toString("utf8");
        JSON.parse(raw);
        const tmp = `${DATA_FILE}.tmp`;
        fs.writeFileSync(tmp, raw, { mode: 0o600 });
        fs.renameSync(tmp, DATA_FILE);
        res.writeHead(200, { "Content-Type": "application/json" }).end('{"ok":true}');
      } catch {
        res.writeHead(400).end("Invalid JSON");
      }
    });
    return;
  }

  res.writeHead(405).end("Method not allowed");
}).listen(PORT, HOST, () => console.log(`ReVLC sync listening on http://${HOST}:${PORT}/sync`));
```

Run it:

```bash
SYNC_TOKEN="your-generated-token" HOST="0.0.0.0" PORT="8787" node sync-server.mjs
```

In ReVLC **Sync -> Settings**, choose **REST JSON endpoint**, set URL to `http://<your-lan-ip>:8787/sync` (or your HTTPS reverse-proxy URL), choose **Bearer Token**, paste the token, and click **Test Connection**.

---

### Option B: Python 3 (`sync_server.py`)

Requires Python 3.8+ (standard library only).

```python
import hmac, json, os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HOST = os.environ.get("HOST", "127.0.0.1")
PORT = int(os.environ.get("PORT", "8787"))
DATA_FILE = os.path.abspath(os.environ.get("SYNC_FILE", "./revlc-sync.json"))
TOKEN = os.environ.get("SYNC_TOKEN", "")
MAX_BYTES = 5 * 1024 * 1024

class SyncHandler(BaseHTTPRequestHandler):
    def _authorized(self):
        if not TOKEN:
            return True
        return hmac.compare_digest(self.headers.get("Authorization", ""), f"Bearer {TOKEN}")

    def _valid_path(self):
        return self.path in ("/sync", "/revlc")

    def do_GET(self):
        if not self._authorized(): return self.send_error(401)
        if not self._valid_path() or not os.path.exists(DATA_FILE): return self.send_error(404)
        with open(DATA_FILE, "rb") as f:
            data = f.read()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_PUT(self):
        if not self._authorized(): return self.send_error(401)
        if not self._valid_path(): return self.send_error(404)
        length = int(self.headers.get("Content-Length", "0"))
        if length <= 0 or length > MAX_BYTES: return self.send_error(413)
        raw = self.rfile.read(length)
        try:
            json.loads(raw.decode("utf-8"))
        except Exception:
            return self.send_error(400, "Invalid JSON")
        tmp = f"{DATA_FILE}.tmp"
        with open(tmp, "wb") as f:
            f.write(raw)
        os.chmod(tmp, 0o600)
        os.replace(tmp, DATA_FILE)
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"ok":true}')

    do_POST = do_PUT

if __name__ == "__main__":
    print(f"ReVLC sync listening on http://{HOST}:{PORT}/sync")
    ThreadingHTTPServer((HOST, PORT), SyncHandler).serve_forever()
```

Run it:

```bash
SYNC_TOKEN="your-generated-token" HOST="0.0.0.0" PORT="8787" python3 sync_server.py
```

---

## Using WebDAV (Nextcloud, OwnCloud, Caddy, rclone)

### Nextcloud / OwnCloud

1. Open Nextcloud **Settings -> Security -> Devices & sessions** and create a dedicated **App password** for ReVLC (do not reuse your main account password).
2. In ReVLC **Sync -> Settings**:
   - **Protocol Mode**: `WebDAV JSON file`
   - **Server URL**: `https://cloud.example.com/remote.php/dav/files/<username>/revlc-sync.json`
   - **Authentication Method**: `Basic (Username & Password)`
   - **Username**: your Nextcloud username
   - **Password**: the generated App password
3. Click **Test Connection**, then **Sync Now**.

### rclone (`rclone serve webdav`)

Serve any local folder or rclone remote over WebDAV:

```bash
rclone serve webdav /path/to/sync-folder --addr 127.0.0.1:8080 --user revlc --pass "strong-password"
```

Set ReVLC's URL to `http://127.0.0.1:8080/revlc-sync.json` (or your HTTPS proxy URL) with Basic auth.

### Caddy WebDAV

Place Caddy (with the `caddy-webdav` module) in front of a directory with automatic TLS and `basic_auth`, then point ReVLC at `https://dav.example.com/revlc-sync.json`.

---

## Security Recommendations

- **Always use HTTPS outside your LAN/localhost**: Put the reference server behind Caddy, Nginx, Traefik, Tailscale Serve, or Cloudflare Tunnel so Bearer tokens and Basic Auth headers are never sent in plaintext over the internet.
- **Use a strong, unique token or App Password**: Generate at least 256 bits of randomness (`openssl rand -hex 32`) for `SYNC_TOKEN`, and use Nextcloud/OwnCloud App Passwords so access can be revoked per device.
- **Restrict binding by default**: Keep `HOST=127.0.0.1` when running behind a local reverse proxy, or restrict port `8787` to your private LAN / WireGuard / Tailscale interface.
- **Protect the data file**: Store `revlc-sync.json` in a directory readable only by the service user (`0600` file permissions).
- **Never commit tokens or URLs**: ReVLC stores your sync settings privately in your local extension data directory and never logs tokens or passwords.
