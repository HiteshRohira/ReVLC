# Watch Party Server Guide

ReVLC's **Watch Party** add-on (`addons/watch-party.lua`) lets friends in the same room watch local copies of the same movie in sync over any server you control. No video data is uploaded or streamed through the server: each viewer plays their own local file while the server relays tiny JSON playback events, ready checks, file duration checks, and room chat over HTTP long-polling.

You can host a Watch Party server on a laptop on your Wi-Fi, a Raspberry Pi, a NAS, or a VPS in under a minute using one of the zero-dependency servers below.

---

## Quick Start (60 Seconds)

1. Save either `watch-party-server.mjs` (Node.js 18+) or `watch_party_server.py` (Python 3.8+) from the sections below.
2. (Recommended) Generate a shared room access token:

   ```bash
   openssl rand -hex 24
   ```

3. Start the server:

   ```bash
   # Node.js
   WATCH_PARTY_TOKEN="your-secret-token" HOST="0.0.0.0" PORT="8787" node watch-party-server.mjs

   # Or Python 3
   WATCH_PARTY_TOKEN="your-secret-token" HOST="0.0.0.0" PORT="8787" python3 watch_party_server.py
   ```

4. In ReVLC, open **Watch Party** in the sidebar:
   - Paste the **Server address** (e.g. `http://192.168.1.10:8787` on your LAN, or `https://party.example.com` behind HTTPS) and click **Next**.
   - If the server has an access token, open **Settings** and save it as the server's password. Your name is there too.
   - Click **Start** to make a new room, then **Copy code** and send the code to your friends. They paste it as **Room code from a friend** and click **Join**.
   - Open your copy of the film in ReVLC. The **Watch Party** panel beside the video has the room, who's ready, and the chat.

---

## Protocol Specification

All requests and responses use UTF-8 JSON (`Content-Type: application/json`). A request body is a JSON object of up to 64 KB, sent with its `Content-Length`.
Base URL `<base>` has no trailing slash (e.g. `https://party.example.com` or `https://example.com/party`).
Room names `<room>` are URL-encoded path segments (1-64 characters).

### Authentication (Optional)

When the server's password (its access token) is saved in the add-on's settings, ReVLC sends:

```http
Authorization: Bearer <token>
```

Servers should validate the token in constant time and return `401 Unauthorized` when missing or invalid.

### Endpoints

| Action | Method & Path | Purpose |
| --- | --- | --- |
| Health check | `GET <base>/health` | Verifies server reachability and auth |
| Join room | `POST <base>/rooms/<room>/join` | Registers/updates a viewer and returns current room snapshot |
| Long-poll events | `GET <base>/rooms/<room>/events?since=<seq>&clientId=<id>&timeout=25` | Waits up to `timeout` seconds and returns immediately on any new event |
| Send event | `POST <base>/rooms/<room>/event` | Broadcasts playback control, ready state, file info, or chat |
| Leave room | `POST <base>/rooms/<room>/leave` | Removes viewer from room and notifies remaining members |

---

### 1. `GET <base>/health`

Response `200 OK`:

```json
{
  "ok": true,
  "service": "revlc-watch-party",
  "serverTime": 1735430400.123
}
```

### 2. `POST <base>/rooms/<room>/join`

Request body:

```json
{
  "clientId": "wp_a1b2c3d4e5f6",
  "name": "Alice",
  "file": "Movie.2024.1080p.mkv",
  "duration": 5412.5,
  "ready": false
}
```

- `file` contains **only the filename** (never a full local directory path).
- `duration` is in **seconds** (`0` if no video is loaded).

Response `200 OK`:

```json
{
  "seq": 12,
  "serverTime": 1735430400.123,
  "state": {
    "playing": true,
    "time": 1234.5,
    "rate": 1.0,
    "updatedAt": 1735430398.9,
    "updatedBy": "wp_other",
    "updatedByName": "Bob"
  },
  "members": [
    {
      "clientId": "wp_a1b2c3d4e5f6",
      "name": "Alice",
      "file": "Movie.2024.1080p.mkv",
      "duration": 5412.5,
      "ready": false
    }
  ],
  "messages": [
    {
      "seq": 11,
      "clientId": "wp_other",
      "name": "Bob",
      "text": "Ready to start?",
      "at": 1735430390.0
    }
  ]
}
```

### 3. `GET <base>/rooms/<room>/events?since=<seq>&clientId=<id>&timeout=25`

- Refreshes `clientId`'s `lastSeen` timestamp so presence stays alive while polling.
- If the room's current `seq` is already greater than `since`, returns immediately.
- If `members` in the answer leaves out `clientId`, the server had dropped that viewer for being away too long, and ReVLC joins the room again.
- Otherwise holds the connection open until a new event arrives or `timeout` seconds elapse (clamped to `1..30` seconds; ReVLC uses `25` seconds, safely under its 60-second HTTP timeout).

Response `200 OK`:

```json
{
  "seq": 14,
  "serverTime": 1735430412.456,
  "state": {
    "playing": false,
    "time": 1246.0,
    "rate": 1.0,
    "updatedAt": 1735430412.4,
    "updatedBy": "wp_other",
    "updatedByName": "Bob"
  },
  "members": [
    {
      "clientId": "wp_a1b2c3d4e5f6",
      "name": "Alice",
      "file": "Movie.2024.1080p.mkv",
      "duration": 5412.5,
      "ready": true
    }
  ],
  "events": [
    {
      "seq": 13,
      "type": "pause",
      "clientId": "wp_other",
      "name": "Bob",
      "time": 1246.0,
      "playing": false,
      "rate": 1.0,
      "at": 1735430412.4
    },
    {
      "seq": 14,
      "type": "chat",
      "clientId": "wp_other",
      "name": "Bob",
      "text": "Grabbing snacks!",
      "at": 1735430412.45
    }
  ]
}
```

### 4. `POST <base>/rooms/<room>/event`

Request body:

```json
{
  "clientId": "wp_a1b2c3d4e5f6",
  "type": "play",
  "time": 1246.0,
  "playing": true,
  "rate": 1.0,
  "name": "Alice",
  "file": "Movie.2024.1080p.mkv",
  "duration": 5412.5,
  "ready": true
}
```

`name`, `file`, `duration` and `ready` say who is sending, in case the server dropped them and takes them back with this event. For someone already in the room, only a `"file"` or `"ready"` event changes them. A `time` or `rate` that is missing or isn't a number leaves the room's as it is.

Supported `type` values:

- `"play"`: Resumes room playback at `time` and `rate`.
- `"pause"`: Pauses room playback at `time` and `rate`.
- `"seek"`: Moves room timestamp to `time` (optionally updating `playing` and `rate`).
- `"rate"`: Changes playback speed (`rate`, e.g. `1.25`) at `time`.
- `"sync"`: Authoritatively broadcasts sender's `playing`, `time`, and `rate` so all viewers snap to it.
- `"ready"`: Sets member's `ready` boolean.
- `"file"`: Updates member's loaded `file` (basename) and `duration` (seconds).
- `"chat"`: Appends a chat message (`text`, up to 500 characters) to the room's message history and notifies everyone.

Server-generated events also appear in `events`:

- `"join"`: Emitted when a viewer joins.
- `"leave"`: Emitted when a viewer leaves (`reason: "left"`) or times out (`reason: "timeout"`).

Response `200 OK`:

```json
{
  "ok": true,
  "seq": 15,
  "serverTime": 1735430420.0,
  "state": { "...": "..." },
  "members": [ "..." ]
}
```

### 5. `POST <base>/rooms/<room>/leave`

Request body:

```json
{
  "clientId": "wp_a1b2c3d4e5f6"
}
```

Response `200 OK`:

```json
{
  "ok": true
}
```

### Errors and limits

Errors come as `{ "error": "..." }` with one of these statuses:

| Status | When |
| --- | --- |
| `400` | The body isn't a JSON object, or something in it is missing |
| `401` | The access token is missing or wrong |
| `403` | The room is full (50 people) |
| `404` | There's no such room or address |
| `411` | The body was sent without `Content-Length` |
| `413` | The body is over 64 KB |
| `429` | The server has too many rooms (200) or waiting requests (500). ReVLC tries again by itself while you're in a room |

When all 200 rooms are taken, a new one replaces the room that has been empty the longest. To change the limits, edit the numbers at the top of either server.

### Clock Offset & Drift Synchronization

Including `serverTime` (Unix timestamp in floating-point seconds) in responses allows each ReVLC client to estimate its clock offset against the server using a monotonic local clock. When a `play` or `sync` event arrives with `updatedAt`, each viewer compensates accurately for network latency and clock skew between laptops.

---

## Reference Server A: Node.js (`watch-party-server.mjs`)

Requires **Node.js 18+**. Zero third-party dependencies.

```javascript
import http from "node:http";
import crypto from "node:crypto";

const HOST = process.env.HOST || "127.0.0.1";
const PORT = Number(process.env.PORT || 8787);
const TOKEN = process.env.WATCH_PARTY_TOKEN || "";
const MEMBER_TIMEOUT_SEC = Math.max(15, Number(process.env.MEMBER_TIMEOUT || 45));
const ROOM_TTL_SEC = Math.max(60, Number(process.env.ROOM_TTL || 3600));
const MAX_BODY_BYTES = 64 * 1024;
const MAX_ROOMS = 200;
const MAX_MEMBERS = 50;
const MAX_WAITERS = 500; // requests waiting for news, in all rooms together
const MAX_EVENTS = 200;
const MAX_MESSAGES = 50;

/** @type {Map<string, any>} */
const rooms = new Map();
let waiting = 0;

function nowSec() {
  return Date.now() / 1000;
}

function clamp(n, lo, hi, fallback) {
  // Number(null), Number("") and Number(false) are 0, but mean nothing was sent.
  if (typeof n !== "number" && (typeof n !== "string" || !n.trim())) return fallback;
  const v = Number(n);
  if (!Number.isFinite(v)) return fallback;
  return Math.min(hi, Math.max(lo, v));
}

function cleanStr(val, maxLen) {
  if (typeof val !== "string") return "";
  // Half an emoji (a lone surrogate) can't be sent on as valid JSON.
  const clean = val.replace(/\p{Surrogate}/gu, "").replace(/[\r\n\t]+/g, " ").trim();
  return Array.from(clean).slice(0, maxLen).join("");
}

// Compares hashes, which are always as long, so the time says nothing about the token.
function sameText(a, b) {
  const hash = (text) => crypto.createHash("sha256").update(text).digest();
  return crypto.timingSafeEqual(hash(a), hash(b));
}

function authorized(req) {
  if (!TOKEN) return true;
  // Node reads headers as Latin-1; the token is UTF-8.
  const sent = (name) => Buffer.from(String(req.headers[name] || ""), "latin1").toString("utf8");
  return sameText(sent("authorization"), `Bearer ${TOKEN}`) || sameText(sent("x-room-token"), TOKEN);
}

function sendJson(res, status, payload) {
  if (res.headersSent) return;
  const body = JSON.stringify(payload);
  res.writeHead(status, {
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": "no-store",
    "Content-Length": Buffer.byteLength(body),
  });
  res.end(body);
}

function httpError(status, message) {
  return Object.assign(new Error(message), { status });
}

async function readJsonBody(req) {
  if (req.headers["transfer-encoding"]) throw httpError(411, "Content-Length is required");
  const chunks = [];
  let size = 0;
  for await (const chunk of req.iterator({ destroyOnReturn: false })) {
    size += chunk.length;
    if (size > MAX_BODY_BYTES) throw httpError(413, "Payload too large");
    chunks.push(chunk);
  }
  let body;
  try {
    body = JSON.parse(Buffer.concat(chunks).toString("utf8").trim() || "{}");
  } catch {
    throw httpError(400, "Invalid JSON");
  }
  if (!body || typeof body !== "object" || Array.isArray(body)) throw httpError(400, "JSON object expected");
  return body;
}

function memberFrom(clientId, body) {
  return {
    clientId,
    name: cleanStr(body.name, 40) || "Viewer",
    file: cleanStr(body.file, 200),
    duration: clamp(body.duration, 0, 86400 * 7, 0),
    ready: body.ready === true,
    lastSeen: nowSec(),
  };
}

// Makes space for another room: the one that has been empty the longest goes.
function dropAnEmptyRoom() {
  let oldest = null;
  for (const room of rooms.values()) {
    if (room.members.size || room.waiters.size) continue;
    if (!oldest || room.lastActivity < oldest.lastActivity) oldest = room;
  }
  if (oldest) rooms.delete(oldest.id);
  return oldest !== null;
}

function getOrCreateRoom(roomId) {
  let room = rooms.get(roomId);
  if (!room) {
    if (rooms.size >= MAX_ROOMS && !dropAnEmptyRoom()) throw httpError(429, "Too many rooms");
    room = {
      id: roomId,
      seq: 0,
      lastActivity: nowSec(),
      state: {
        playing: false,
        time: 0,
        rate: 1.0,
        updatedAt: 0,
        updatedBy: "",
        updatedByName: "",
      },
      members: new Map(),
      events: [],
      messages: [],
      waiters: new Set(),
    };
    rooms.set(roomId, room);
  }
  return room;
}

function serializeMembers(room) {
  return Array.from(room.members.values()).map((m) => ({
    clientId: m.clientId,
    name: m.name,
    file: m.file,
    duration: m.duration,
    ready: m.ready,
  }));
}

function pushEvent(room, ev) {
  room.seq += 1;
  room.lastActivity = nowSec();
  const entry = { seq: room.seq, at: room.lastActivity, ...ev };
  room.events.push(entry);
  if (room.events.length > MAX_EVENTS) {
    room.events.splice(0, room.events.length - MAX_EVENTS);
  }
  wakeWaiters(room);
  return entry;
}

function stopWaiting(room, waiter) {
  if (!room.waiters.delete(waiter)) return false;
  waiting -= 1;
  clearTimeout(waiter.timer);
  return true;
}

function wakeWaiters(room) {
  if (room.waiters.size === 0) return;
  const members = serializeMembers(room);
  const serverTime = nowSec();
  for (const waiter of Array.from(room.waiters)) {
    stopWaiting(room, waiter);
    const events = room.events.filter((e) => e.seq > waiter.since);
    sendJson(waiter.res, 200, {
      seq: room.seq,
      serverTime,
      state: room.state,
      members,
      events,
    });
  }
}

function parseRoute(urlPath) {
  if (urlPath === "/health") return { kind: "health" };
  const match = urlPath.match(/^\/rooms\/([^/]+)\/(join|events|event|leave)$/);
  if (!match) return null;
  let roomId = "";
  try {
    roomId = decodeURIComponent(match[1]);
  } catch {
    return null;
  }
  roomId = cleanStr(roomId, 64);
  if (!roomId || roomId.includes("/") || roomId.includes("..")) return null;
  return { kind: match[2], roomId };
}

// Sweep timed-out members and expired empty rooms every 10 seconds.
const sweepTimer = setInterval(() => {
  const now = nowSec();
  for (const [roomId, room] of rooms.entries()) {
    const expired = [];
    for (const [cid, member] of room.members.entries()) {
      if (now - member.lastSeen > MEMBER_TIMEOUT_SEC) {
        expired.push(member);
        room.members.delete(cid);
      }
    }
    for (const member of expired) {
      pushEvent(room, {
        type: "leave",
        reason: "timeout",
        clientId: member.clientId,
        name: member.name,
      });
    }
    if (
      room.members.size === 0 &&
      room.waiters.size === 0 &&
      now - room.lastActivity > ROOM_TTL_SEC
    ) {
      rooms.delete(roomId);
    }
  }
}, 10_000);
sweepTimer.unref();

async function handle(req, res) {
  if (!authorized(req)) {
    return sendJson(res, 401, { error: "Unauthorized" });
  }

  // Not against the Host header, which can be anything.
  const parsedUrl = URL.canParse(req.url, "http://localhost") ? new URL(req.url, "http://localhost") : null;
  const route = parsedUrl && parseRoute(parsedUrl.pathname);
  if (!route) {
    return sendJson(res, 404, { error: "Not found" });
  }

  if (route.kind === "health" && req.method === "GET") {
    return sendJson(res, 200, {
      ok: true,
      service: "revlc-watch-party",
      serverTime: nowSec(),
    });
  }

  if (route.kind === "join" && req.method === "POST") {
    const body = await readJsonBody(req);
    const clientId = cleanStr(body.clientId, 64);
    if (!clientId) return sendJson(res, 400, { error: "clientId is required" });

    const room = getOrCreateRoom(route.roomId);
    if (!room.members.has(clientId) && room.members.size >= MAX_MEMBERS) {
      return sendJson(res, 403, { error: "Room is full" });
    }

    const isNew = !room.members.has(clientId);
    const member = memberFrom(clientId, body);
    room.members.set(clientId, member);
    room.lastActivity = member.lastSeen;

    if (isNew) {
      pushEvent(room, {
        type: "join",
        clientId: member.clientId,
        name: member.name,
        file: member.file,
        duration: member.duration,
      });
    } else {
      wakeWaiters(room);
    }

    return sendJson(res, 200, {
      seq: room.seq,
      serverTime: nowSec(),
      state: room.state,
      members: serializeMembers(room),
      messages: room.messages,
    });
  }

  if (route.kind === "events" && req.method === "GET") {
    const room = rooms.get(route.roomId);
    if (!room) return sendJson(res, 404, { error: "Room not found" });

    const since = Math.max(0, Math.floor(Number(parsedUrl.searchParams.get("since") || 0)) || 0);
    const clientId = cleanStr(parsedUrl.searchParams.get("clientId") || "", 64);
    const timeoutSec = clamp(parsedUrl.searchParams.get("timeout"), 1, 30, 25);

    const now = nowSec();
    room.lastActivity = now;
    if (clientId && room.members.has(clientId)) {
      room.members.get(clientId).lastSeen = now;
    }

    if (room.seq > since) {
      const events = room.events.filter((e) => e.seq > since);
      return sendJson(res, 200, {
        seq: room.seq,
        serverTime: nowSec(),
        state: room.state,
        members: serializeMembers(room),
        events,
      });
    }

    if (waiting >= MAX_WAITERS) return sendJson(res, 429, { error: "Too many requests" });
    const waiter = { res, since, timer: null };
    waiter.timer = setTimeout(() => {
      stopWaiting(room, waiter);
      if (clientId && room.members.has(clientId)) {
        room.members.get(clientId).lastSeen = nowSec();
      }
      sendJson(res, 200, {
        seq: room.seq,
        serverTime: nowSec(),
        state: room.state,
        members: serializeMembers(room),
        events: [],
      });
    }, timeoutSec * 1000);

    room.waiters.add(waiter);
    waiting += 1;
    res.on("close", () => stopWaiting(room, waiter));
    return;
  }

  if (route.kind === "event" && req.method === "POST") {
    const body = await readJsonBody(req);
    const room = rooms.get(route.roomId);
    if (!room) return sendJson(res, 404, { error: "Room not found" });

    const clientId = cleanStr(body.clientId, 64);
    const type = cleanStr(body.type, 24);
    if (!clientId || !type) {
      return sendJson(res, 400, { error: "clientId and type are required" });
    }

    const now = nowSec();
    let member = room.members.get(clientId);
    if (!member) {
      if (room.members.size >= MAX_MEMBERS) {
        return sendJson(res, 403, { error: "Room is full" });
      }
      member = memberFrom(clientId, body);
      room.members.set(clientId, member);
    } else {
      member.lastSeen = now;
    }

    const time = clamp(body.time, 0, 86400 * 7, room.state.time);
    const rate = clamp(body.rate, 0.25, 4.0, room.state.rate || 1.0);

    if (type === "play" || type === "pause" || type === "seek" || type === "rate" || type === "sync") {
      const playing =
        type === "play"
          ? true
          : type === "pause"
            ? false
            : typeof body.playing === "boolean"
              ? body.playing
              : room.state.playing;

      room.state = {
        playing,
        time,
        rate,
        updatedAt: now,
        updatedBy: clientId,
        updatedByName: member.name,
      };
      pushEvent(room, {
        type,
        clientId,
        name: member.name,
        playing,
        time,
        rate,
      });
    } else if (type === "ready") {
      member.ready = body.ready === true;
      pushEvent(room, {
        type: "ready",
        clientId,
        name: member.name,
        ready: member.ready,
      });
    } else if (type === "file") {
      member.file = cleanStr(body.file, 200);
      member.duration = clamp(body.duration, 0, 86400 * 7, 0);
      pushEvent(room, {
        type: "file",
        clientId,
        name: member.name,
        file: member.file,
        duration: member.duration,
      });
    } else if (type === "chat") {
      const text = cleanStr(body.text, 500);
      if (!text) return sendJson(res, 400, { error: "Chat text cannot be empty" });
      const entry = pushEvent(room, {
        type: "chat",
        clientId,
        name: member.name,
        text,
      });
      room.messages.push({
        seq: entry.seq,
        clientId,
        name: member.name,
        text,
        at: entry.at,
      });
      if (room.messages.length > MAX_MESSAGES) {
        room.messages.splice(0, room.messages.length - MAX_MESSAGES);
      }
    } else {
      return sendJson(res, 400, { error: "Unsupported event type" });
    }

    return sendJson(res, 200, {
      ok: true,
      seq: room.seq,
      serverTime: nowSec(),
      state: room.state,
      members: serializeMembers(room),
    });
  }

  if (route.kind === "leave" && req.method === "POST") {
    const body = await readJsonBody(req);
    const room = rooms.get(route.roomId);
    if (!room) return sendJson(res, 200, { ok: true });

    const clientId = cleanStr(body.clientId, 64);
    const member = clientId ? room.members.get(clientId) : null;
    if (member) {
      room.members.delete(clientId);
      pushEvent(room, {
        type: "leave",
        reason: "left",
        clientId: member.clientId,
        name: member.name,
      });
    }
    return sendJson(res, 200, { ok: true });
  }

  sendJson(res, 405, { error: "Method not allowed" });
}

// Whatever goes wrong with one request, the others go on.
const server = http.createServer(async (req, res) => {
  try {
    await handle(req, res);
  } catch (err) {
    if (!err.status) console.error(err);
    // What's left of a request that wasn't read to its end can't be followed by another.
    if (!req.complete) res.setHeader("Connection", "close");
    sendJson(res, err.status || 500, { error: err.status ? err.message : "Server error" });
  }
});
server.requestTimeout = 30_000; // to send a request, not to wait for its answer
server.maxConnections = 1000;

server.listen(PORT, HOST, () => {
  console.log(`ReVLC Watch Party server listening on http://${HOST}:${PORT}`);
});
```

Run it:

```bash
WATCH_PARTY_TOKEN="your-secret-token" HOST="0.0.0.0" PORT="8787" node watch-party-server.mjs
```

---

## Reference Server B: Python 3 (`watch_party_server.py`)

Requires **Python 3.8+** (standard library only). Uses `ThreadingHTTPServer` with a per-room `threading.Condition` for instant long-poll wakeups and a background cleanup thread.

```python
import hashlib
import hmac
import json
import os
import re
import sys
import threading
import time
import traceback
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, unquote, urlparse

HOST = os.environ.get("HOST", "127.0.0.1")
PORT = int(os.environ.get("PORT", "8787"))
TOKEN = os.environ.get("WATCH_PARTY_TOKEN", "")
MEMBER_TIMEOUT_SEC = max(15.0, float(os.environ.get("MEMBER_TIMEOUT", "45")))
ROOM_TTL_SEC = max(60.0, float(os.environ.get("ROOM_TTL", "3600")))
MAX_BODY_BYTES = 64 * 1024
MAX_ROOMS = 200
MAX_MEMBERS = 50
MAX_WAITERS = 500  # requests waiting for news, in all rooms together
MAX_CONNECTIONS = 1000  # each has a thread
MAX_EVENTS = 200
MAX_MESSAGES = 50

ROOM_PATH_RE = re.compile(r"^/rooms/([^/]+)/(join|events|event|leave)$")

rooms_lock = threading.Lock()
rooms = {}
waiting = threading.BoundedSemaphore(MAX_WAITERS)


def clean_str(val, max_len):
    if not isinstance(val, str):
        return ""
    # Half an emoji (a lone surrogate) can't be sent on as valid JSON.
    val = re.sub(r"[\ud800-\udfff]", "", val)
    return re.sub(r"[\r\n\t]+", " ", val).strip()[:max_len]


def clamp_float(val, lo, hi, fallback):
    if isinstance(val, bool):
        return fallback
    try:
        n = float(val)
    except (TypeError, ValueError, OverflowError):
        return fallback
    if n != n or n == float("inf") or n == float("-inf"):
        return fallback
    return min(hi, max(lo, n))


class HttpError(Exception):
    def __init__(self, status, message):
        super().__init__(message)
        self.status = status


def same_text(a, b):
    """Compares hashes, which are always as long, so the time says nothing about the token."""
    return hmac.compare_digest(hashlib.sha256(a).digest(), hashlib.sha256(b).digest())


def member_from(client_id, body):
    return {
        "clientId": client_id,
        "name": clean_str(body.get("name"), 40) or "Viewer",
        "file": clean_str(body.get("file"), 200),
        "duration": clamp_float(body.get("duration"), 0.0, 86400.0 * 7, 0.0),
        "ready": body.get("ready") is True,
        "lastSeen": time.time(),
    }


class Room:
    def __init__(self, room_id):
        self.id = room_id
        self.lock = threading.Lock()
        self.cond = threading.Condition(self.lock)
        self.seq = 0
        self.last_activity = time.time()
        self.state = {
            "playing": False,
            "time": 0.0,
            "rate": 1.0,
            "updatedAt": 0.0,
            "updatedBy": "",
            "updatedByName": "",
        }
        self.members = {}
        self.events = []
        self.messages = []
        self.waiters = 0
        self.changes = 0  # goes up when waiting requests should answer

    def serialize_members(self):
        return [
            {
                "clientId": m["clientId"],
                "name": m["name"],
                "file": m["file"],
                "duration": m["duration"],
                "ready": m["ready"],
            }
            for m in self.members.values()
        ]

    def wake_waiters(self):
        self.changes += 1
        self.cond.notify_all()

    def push_event(self, ev):
        self.seq += 1
        self.last_activity = time.time()
        entry = {"seq": self.seq, "at": self.last_activity}
        entry.update(ev)
        self.events.append(entry)
        if len(self.events) > MAX_EVENTS:
            del self.events[: len(self.events) - MAX_EVENTS]
        self.wake_waiters()
        return entry


def drop_an_empty_room():
    """Makes space for another room: the one that has been empty the longest goes."""
    empty = [room for room in rooms.values() if not room.members and not room.waiters]
    if not empty:
        return False
    del rooms[min(empty, key=lambda room: room.last_activity).id]
    return True


def get_room(room_id):
    with rooms_lock:
        room = rooms.get(room_id)
    if room is None:
        raise HttpError(404, "Room not found")
    return room


def sweep():
    now = time.time()
    with rooms_lock:
        for room_id, room in list(rooms.items()):
            with room.cond:
                for m in list(room.members.values()):
                    if now - m["lastSeen"] > MEMBER_TIMEOUT_SEC:
                        del room.members[m["clientId"]]
                        room.push_event({
                            "type": "leave",
                            "reason": "timeout",
                            "clientId": m["clientId"],
                            "name": m["name"],
                        })
                if (
                    not room.members
                    and room.waiters == 0
                    and now - room.last_activity > ROOM_TTL_SEC
                ):
                    del rooms[room_id]


def sweeper_loop():
    while True:
        time.sleep(10)
        sweep()


class WatchPartyServer(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True
    request_queue_size = 128  # connections that may arrive at once
    connections = threading.BoundedSemaphore(MAX_CONNECTIONS)

    def process_request(self, request, client_address):
        if not self.connections.acquire(blocking=False):
            return self.shutdown_request(request)
        try:
            super().process_request(request, client_address)
        except Exception:
            self.connections.release()
            raise

    def process_request_thread(self, request, client_address):
        try:
            super().process_request_thread(request, client_address)
        finally:
            self.connections.release()

    def handle_error(self, request, client_address):
        if not isinstance(sys.exc_info()[1], OSError):  # someone who hung up is no error
            super().handle_error(request, client_address)


class WatchPartyHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    timeout = 30  # seconds to send a request, not to wait for its answer

    def log_message(self, fmt, *args):
        # Keep console output clean; override or remove to log every request.
        pass

    def _authorized(self):
        if not TOKEN:
            return True
        # Python reads headers as Latin-1; the token is UTF-8.
        def sent(name):
            return self.headers.get(name, "").encode("latin-1", "replace")

        token = TOKEN.encode("utf-8", "surrogateescape")
        return same_text(sent("Authorization"), b"Bearer " + token) or same_text(sent("X-Room-Token"), token)

    def _send_json(self, status, payload):
        raw = json.dumps(payload).encode("utf-8")
        try:
            self.send_response(status)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(raw)))
            if self.close_connection:
                self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(raw)
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass

    def _read_json(self):
        if "Transfer-Encoding" in self.headers:
            raise HttpError(411, "Content-Length is required")
        length = self.headers.get("Content-Length", "0")
        if not (length.isascii() and length.isdigit()):
            raise HttpError(400, "Invalid Content-Length")
        if len(length) > 9 or int(length) > MAX_BODY_BYTES:
            raise HttpError(413, "Payload too large")
        raw = self.rfile.read(int(length))
        self.close_connection = not self.keep_open
        try:
            data = json.loads(raw.decode("utf-8").strip() or "{}")
        except (ValueError, RecursionError):
            raise HttpError(400, "Invalid JSON")
        if not isinstance(data, dict):
            raise HttpError(400, "JSON object expected")
        return data

    def _parse_route(self):
        try:
            parsed = urlparse(self.path)
        except ValueError:
            return None
        if parsed.path == "/health":
            return ("health", "", parsed)
        m = ROOM_PATH_RE.match(parsed.path)
        if not m:
            return None
        try:
            room_id = clean_str(unquote(m.group(1), errors="strict"), 64)
        except UnicodeDecodeError:
            return None
        if not room_id or "/" in room_id or ".." in room_id:
            return None
        return (m.group(2), room_id, parsed)

    def do_GET(self):
        self._answer(self._get)

    def do_POST(self):
        self._answer(self._post)

    def _answer(self, handle):
        """Whatever goes wrong with one request, the others go on."""
        self.keep_open = not self.close_connection
        # A body that isn't read would be taken for the next request.
        if "Content-Length" in self.headers or "Transfer-Encoding" in self.headers:
            self.close_connection = True
        try:
            handle()
        except HttpError as err:
            self._send_json(err.status, {"error": str(err)})
        except OSError:
            self.close_connection = True  # the other side is gone, or too slow
        except Exception:
            traceback.print_exc()
            self.close_connection = True
            self._send_json(500, {"error": "Server error"})

    def _get(self):
        if not self._authorized():
            return self._send_json(401, {"error": "Unauthorized"})
        route = self._parse_route()
        if not route:
            return self._send_json(404, {"error": "Not found"})

        kind, room_id, parsed = route
        if kind == "health":
            return self._send_json(200, {
                "ok": True,
                "service": "revlc-watch-party",
                "serverTime": time.time(),
            })

        if kind != "events":
            return self._send_json(405, {"error": "Method not allowed"})

        room = get_room(room_id)

        qs = parse_qs(parsed.query)
        try:
            since = max(0, int((qs.get("since") or ["0"])[0]))
        except ValueError:
            since = 0
        client_id = clean_str((qs.get("clientId") or [""])[0], 64)
        timeout_sec = clamp_float((qs.get("timeout") or ["25"])[0], 1.0, 30.0, 25.0)

        deadline = time.monotonic() + timeout_sec
        with room.cond:
            now = time.time()
            room.last_activity = now
            if client_id and client_id in room.members:
                room.members[client_id]["lastSeen"] = now

            if room.seq <= since:
                if not waiting.acquire(blocking=False):
                    raise HttpError(429, "Too many requests")
                room.waiters += 1
                changes = room.changes
                try:
                    while room.changes == changes:
                        remaining = deadline - time.monotonic()
                        if remaining <= 0:
                            break
                        room.cond.wait(timeout=remaining)
                finally:
                    room.waiters -= 1
                    waiting.release()

            if client_id and client_id in room.members:
                room.members[client_id]["lastSeen"] = time.time()

            events = [e for e in room.events if e["seq"] > since]
            payload = {
                "seq": room.seq,
                "serverTime": time.time(),
                "state": dict(room.state),
                "members": room.serialize_members(),
                "events": events,
            }

        self._send_json(200, payload)

    def _post(self):
        if not self._authorized():
            return self._send_json(401, {"error": "Unauthorized"})
        route = self._parse_route()
        if not route:
            return self._send_json(404, {"error": "Not found"})

        kind, room_id, _ = route
        if kind not in ("join", "event", "leave"):
            return self._send_json(405, {"error": "Method not allowed"})

        body = self._read_json()

        if kind == "join":
            client_id = clean_str(body.get("clientId"), 64)
            if not client_id:
                return self._send_json(400, {"error": "clientId is required"})
            member = member_from(client_id, body)
            # Both locks, so the room isn't dropped as an empty one before the member is in it.
            with rooms_lock:
                room = rooms.get(room_id)
                if room is None:
                    if len(rooms) >= MAX_ROOMS and not drop_an_empty_room():
                        raise HttpError(429, "Too many rooms")
                    room = rooms[room_id] = Room(room_id)
                room.lock.acquire()
            try:
                is_new = client_id not in room.members
                if is_new and len(room.members) >= MAX_MEMBERS:
                    raise HttpError(403, "Room is full")
                room.members[client_id] = member
                room.last_activity = member["lastSeen"]
                if is_new:
                    room.push_event({
                        "type": "join",
                        "clientId": member["clientId"],
                        "name": member["name"],
                        "file": member["file"],
                        "duration": member["duration"],
                    })
                else:
                    room.wake_waiters()
                payload = {
                    "seq": room.seq,
                    "serverTime": time.time(),
                    "state": dict(room.state),
                    "members": room.serialize_members(),
                    "messages": list(room.messages),
                }
            finally:
                room.lock.release()
            return self._send_json(200, payload)

        if kind == "event":
            room = get_room(room_id)
            client_id = clean_str(body.get("clientId"), 64)
            ev_type = clean_str(body.get("type"), 24)
            if not client_id or not ev_type:
                return self._send_json(400, {"error": "clientId and type are required"})

            with room.cond:
                now = time.time()
                member = room.members.get(client_id)
                if member is None:
                    if len(room.members) >= MAX_MEMBERS:
                        raise HttpError(403, "Room is full")
                    member = member_from(client_id, body)
                    room.members[client_id] = member
                else:
                    member["lastSeen"] = now

                ev_time = clamp_float(body.get("time"), 0.0, 86400.0 * 7, room.state["time"])
                ev_rate = clamp_float(body.get("rate"), 0.25, 4.0, room.state["rate"] or 1.0)

                if ev_type in ("play", "pause", "seek", "rate", "sync"):
                    if ev_type == "play":
                        playing = True
                    elif ev_type == "pause":
                        playing = False
                    elif isinstance(body.get("playing"), bool):
                        playing = body["playing"]
                    else:
                        playing = room.state["playing"]

                    room.state = {
                        "playing": playing,
                        "time": ev_time,
                        "rate": ev_rate,
                        "updatedAt": now,
                        "updatedBy": client_id,
                        "updatedByName": member["name"],
                    }
                    room.push_event({
                        "type": ev_type,
                        "clientId": client_id,
                        "name": member["name"],
                        "playing": playing,
                        "time": ev_time,
                        "rate": ev_rate,
                    })
                elif ev_type == "ready":
                    member["ready"] = body.get("ready") is True
                    room.push_event({
                        "type": "ready",
                        "clientId": client_id,
                        "name": member["name"],
                        "ready": member["ready"],
                    })
                elif ev_type == "file":
                    member["file"] = clean_str(body.get("file"), 200)
                    member["duration"] = clamp_float(body.get("duration"), 0.0, 86400.0 * 7, 0.0)
                    room.push_event({
                        "type": "file",
                        "clientId": client_id,
                        "name": member["name"],
                        "file": member["file"],
                        "duration": member["duration"],
                    })
                elif ev_type == "chat":
                    text = clean_str(body.get("text"), 500)
                    if not text:
                        return self._send_json(400, {"error": "Chat text cannot be empty"})
                    entry = room.push_event({
                        "type": "chat",
                        "clientId": client_id,
                        "name": member["name"],
                        "text": text,
                    })
                    room.messages.append({
                        "seq": entry["seq"],
                        "clientId": client_id,
                        "name": member["name"],
                        "text": text,
                        "at": entry["at"],
                    })
                    if len(room.messages) > MAX_MESSAGES:
                        del room.messages[: len(room.messages) - MAX_MESSAGES]
                else:
                    return self._send_json(400, {"error": "Unsupported event type"})

                payload = {
                    "ok": True,
                    "seq": room.seq,
                    "serverTime": time.time(),
                    "state": dict(room.state),
                    "members": room.serialize_members(),
                }
            return self._send_json(200, payload)

        if kind == "leave":
            with rooms_lock:
                room = rooms.get(room_id)
            if room is None:
                return self._send_json(200, {"ok": True})
            client_id = clean_str(body.get("clientId"), 64)
            with room.cond:
                member = room.members.pop(client_id, None) if client_id else None
                if member is not None:
                    room.push_event({
                        "type": "leave",
                        "reason": "left",
                        "clientId": member["clientId"],
                        "name": member["name"],
                    })
            return self._send_json(200, {"ok": True})


if __name__ == "__main__":
    t = threading.Thread(target=sweeper_loop, daemon=True)
    t.start()
    print(f"ReVLC Watch Party server listening on http://{HOST}:{PORT}", flush=True)
    WatchPartyServer((HOST, PORT), WatchPartyHandler).serve_forever()
```

Run it:

```bash
WATCH_PARTY_TOKEN="your-secret-token" HOST="0.0.0.0" PORT="8787" python3 watch_party_server.py
```

---

## Security & Reverse-Proxy Tips

- **Use HTTPS outside your LAN**: Never send a `WATCH_PARTY_TOKEN` or room chat over plain HTTP on the public internet. Put the server behind Caddy, Nginx, Traefik, Tailscale Serve, or Cloudflare Tunnel.
- **Bind locally behind a reverse proxy**: Keep `HOST=127.0.0.1` when fronting with Caddy or Nginx; only use `HOST=0.0.0.0` on a trusted private LAN or Tailscale/WireGuard interface.
- **Caddy example** (automatic TLS, zero buffering config needed):

  ```caddyfile
  party.example.com {
      reverse_proxy 127.0.0.1:8787
  }
  ```

- **Nginx example** (disable buffering and allow long-poll timeouts):

  ```nginx
  location / {
      proxy_pass http://127.0.0.1:8787;
      proxy_http_version 1.1;
      proxy_buffering off;
      proxy_read_timeout 60s;
      proxy_set_header Host $host;
      proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
  }
  ```

- **Tailscale Serve** (share privately with friends on your Tailnet or Funnel without opening firewall ports):

  ```bash
  tailscale serve --bg http://127.0.0.1:8787
  ```

- **Who follows whom**: opening a film doesn't move the others. Whoever opens it later, or joins later, goes to where the first one is: that person's ReVLC sends a `sync` once somebody else has the film open too, unless the server's `state` already says where the room is.
- **Different films**: films whose lengths differ by more than two minutes, or by more than a tenth for shorter ones, are taken for different films. So is a film that someone has gone on from, such as the last episode, if everyone's copies have the same name. ReVLC says so and doesn't keep them in time: it neither moves such a film nor tells the room what's done in it. Once somebody else opens the next one too, they start it together.
- **Two ReVLC windows**: the room stays with the window you joined it in, whatever you open there, and the others' actions reach it also while another window is in front. When you close that window, the room goes to the one in front.
- **Privacy**: ReVLC stores your Watch Party server URL, display name, and optional access token privately in its add-on data folder on your computer, never logs secrets, and only sends the movie's **filename** (basename) and **duration** to the room, never full local file paths or media bytes.
