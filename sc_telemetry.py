"""Live aUEC balance from the game's own telemetry feed.

Star Citizen can serve a local telemetry stream (gRPC on 127.0.0.1) once these
lines are in its USER.cfg:

    grpc.client.server.enabled = 1
    grpc.client.server.address = 127.0.0.1:50051
    grpc.client.server.port = 50051
    server.game.telemetry.enabled = 1

The stream (`GameTelemetryService/TelemetryStream`, an empty request) carries
frames; the actor frame's state holds `uec_balance` (field 6 -> 2 -> 4, int64).
That is the true wallet balance, including mission payouts that never reach
Game.log.

Standard library only, on purpose: the exe stays small and the tray watcher is
untouched. The gRPC client below is the smallest useful slice of HTTP/2 +
length-prefixed protobuf - enough to open this one server-streaming call and
read the frames that come back. Nothing leaves this PC: the socket only ever
connects to 127.0.0.1 (or SC_TELEMETRY_ADDR if you set it for testing).
"""

import os
import re
import socket
import struct
import threading
import time
from datetime import datetime

MARKER = "; --- SC Stats: the game's local telemetry feed for the live aUEC view. " \
         "Remove these lines to switch it off. ---"
ENABLED_LINE = "grpc.client.server.enabled = 1"
ADDRESS_LINE = "grpc.client.server.address = 127.0.0.1:50051"
PORT_LINE = "grpc.client.server.port = 50051"
GAME_TELEMETRY_LINE = "server.game.telemetry.enabled = 1"
TELEMETRY_LINES = (MARKER, ENABLED_LINE, ADDRESS_LINE, PORT_LINE, GAME_TELEMETRY_LINE)
DEFAULT_ADDRS = ("127.0.0.1:50051", "127.0.0.1:2942")  # second one is older builds' port
SERVICE_PATH = "/sc.game.telemetry.v1.GameTelemetryService/TelemetryStream"

_GRPC_ON_RE = re.compile(r"^\s*grpc\.client\.server\.enabled\s*=\s*1\b", re.M)
_GAME_ON_RE = re.compile(r"^\s*server\.game\.telemetry\.enabled\s*=\s*1\b", re.M)
_ADDRESS_RE = re.compile(r'^\s*grpc\.client\.server\.address\s*=\s*"?([^"\s;]+)"?', re.M)
_PORT_RE = re.compile(r"^\s*grpc\.client\.server\.port\s*=\s*(\d+)", re.M)


def user_cfg_path(folder):
    return os.path.join(folder, "USER.cfg")


def telemetry_missing(text):
    """USER.cfg lines still needed for the telemetry feed (on top of any already there,
    including ones another app such as Spooner Systems put in)."""
    lines = []
    if not _GRPC_ON_RE.search(text):
        lines.append(ENABLED_LINE)
    if not _ADDRESS_RE.search(text):
        lines.append(ADDRESS_LINE)
    if not _PORT_RE.search(text):
        lines.append(PORT_LINE)
    if not _GAME_ON_RE.search(text):
        lines.append(GAME_TELEMETRY_LINE)
    return ([MARKER] + lines) if lines else []


def telemetry_addresses(text):
    """Where the game serves telemetry: $SC_TELEMETRY_ADDR, else its USER.cfg address,
    else 127.0.0.1 on the cfg port (default 50051) with the old 2942 as a fallback."""
    env = os.environ.get("SC_TELEMETRY_ADDR", "")
    addrs = [a.strip() for a in env.split(",") if a.strip()]
    if addrs:
        return addrs
    m = _ADDRESS_RE.search(text)
    if m:
        addr = m.group(1)
        if ":" not in addr:
            pm = _PORT_RE.search(text)
            addr = f"{addr}:{pm.group(1) if pm else 50051}"
        return [addr]
    pm = _PORT_RE.search(text)
    port = int(pm.group(1)) if pm else 50051
    addrs = [f"127.0.0.1:{port}"]
    if port != 2942:
        addrs.append("127.0.0.1:2942")
    return addrs


def read_user_cfg(folder):
    """(text, missing lines) for the LIVE folder's USER.cfg ('' if there is no file yet)."""
    try:
        with open(user_cfg_path(folder), "r", encoding="utf-8", errors="replace") as f:
            text = f.read()
    except OSError:
        text = ""
    return text, telemetry_missing(text)


def enable_telemetry(folder):
    """Switch the feed on in USER.cfg: back the file up next to it, then append only the
    missing lines. Returns (done, failed) path lists. The game reads USER.cfg at startup,
    so it must be restarted afterwards (the window says so)."""
    path = user_cfg_path(folder)
    if not os.path.isdir(folder):
        return [], [path]
    try:
        with open(path, "rb") as f:
            raw = f.read()
    except OSError:
        raw = b""
    missing = telemetry_missing(raw.decode("utf-8", errors="replace"))
    if not missing:
        return [], []
    if raw:
        backup = path + ".before-scstats-" + datetime.now().strftime("%Y%m%d-%H%M%S")
        try:
            with open(backup, "wb") as f:
                f.write(raw)
        except OSError:
            return [], [path]
    newline = "\r\n" if b"\r\n" in raw else "\n"
    text = raw.decode("utf-8", errors="replace")
    if text and not text.endswith("\n"):
        text += newline
    text += newline.join(missing) + newline
    try:
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write(text)
    except OSError:
        return [], [path]
    return [path], []


# ------------------------------------------------------------ protobuf --

def _varint(buf, i):
    result, shift = 0, 0
    while i < len(buf) and shift < 70:
        b = buf[i]
        i += 1
        result |= (b & 0x7F) << shift
        if not b & 0x80:
            return result, i
        shift += 7
    raise ValueError("bad varint")


def _fields(buf):
    """(field number, wire type, value) per protobuf field; values are ints for varint
    fields and bytes otherwise. Raises ValueError on anything malformed."""
    i = 0
    while i < len(buf):
        key, i = _varint(buf, i)
        number, wire = key >> 3, key & 7
        if not number:
            raise ValueError("field 0")
        if wire == 0:
            value, i = _varint(buf, i)
            yield number, wire, value
        elif wire == 2:
            length, i = _varint(buf, i)
            if i + length > len(buf):
                raise ValueError("overlong field")
            yield number, wire, buf[i:i + length]
            i += length
        elif wire == 1:
            if i + 8 > len(buf):
                raise ValueError("overlong field")
            yield number, wire, buf[i:i + 8]
            i += 8
        elif wire == 5:
            if i + 4 > len(buf):
                raise ValueError("overlong field")
            yield number, wire, buf[i:i + 4]
            i += 4
        else:
            raise ValueError(f"wire type {wire}")


def _last(buf, number, wire):
    found = None
    for n, w, v in _fields(buf):
        if n == number and w == wire:
            found = v
    return found


def uec_balance_from_message(msg):
    """TelemetryStreamResponse field 6 (actor) -> 2 (state) -> 4 (uec_balance, int64).
    None when that frame carries no balance (most frames carry something else)."""
    try:
        actor = _last(msg, 6, 2)
        if actor is None:
            return None
        state = _last(actor, 2, 2)
        if state is None:
            return None
        value = _last(state, 4, 0)
        if value is None:
            return None
        value &= (1 << 64) - 1
        return value - (1 << 64) if value >= (1 << 63) else value
    except (ValueError, IndexError):
        return None


# --------------------------------------------------------------- HTTP/2 --

PREFACE = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"
FT_DATA, FT_HEADERS, FT_SETTINGS, FT_PING, FT_GOAWAY = 0x0, 0x1, 0x4, 0x6, 0x7


def _frame(ftype, flags, stream_id, payload=b""):
    return len(payload).to_bytes(3, "big") + bytes((ftype, flags)) + \
        (stream_id & 0x7FFFFFFF).to_bytes(4, "big") + payload


def _hpack_int(value, prefix_bits):
    mask = (1 << prefix_bits) - 1
    if value < mask:
        return bytes((value,))
    out = bytearray((mask,))
    value -= mask
    while value >= 0x80:
        out.append((value & 0x7F) | 0x80)
        value >>= 7
    out.append(value)
    return bytes(out)


def _hpack_str(text):
    raw = text.encode("utf-8")
    return _hpack_int(len(raw), 7) + raw


def _hpack_literal(name_index, name, value):
    """Literal Header Field without Indexing, using a static-table name where we can."""
    if name_index:
        return _hpack_int(name_index, 4) + _hpack_str(value)
    return b"\x00" + _hpack_str(name) + _hpack_str(value)


def _request_head(authority):
    # Pseudo-headers go out with literal names, not static-table name indexes: gRPC's
    # C-core HPACK parser rejects an indexed-name :method as an invalid value, however
    # correct the index is. (Checked against a real grpc server: literal names work.)
    block = b"".join((
        _hpack_literal(0, ":method", "POST"),
        _hpack_literal(0, ":scheme", "http"),
        _hpack_literal(0, ":path", SERVICE_PATH),
        _hpack_literal(0, ":authority", authority),
        _hpack_literal(0, "content-type", "application/grpc"),
        _hpack_literal(0, "user-agent", "sc-stats"),
        _hpack_literal(0, "te", "trailers"),
    ))
    return _frame(FT_HEADERS, 0x4, 1, block)  # END_HEADERS


# -------------------------------------------------------------- client --

class LiveAuec:
    """Background thread: keep the telemetry stream open while the game runs and hold the
    latest balance. status is one of "nofolder", "off" (telemetry not in USER.cfg),
    "waiting" (on, but the game is not serving yet), "connected" or "live" (a balance
    has been seen on this connection). folder_supplier() returns the LIVE folder."""

    def __init__(self, folder_supplier):
        self._folder_supplier = folder_supplier
        self._stop = threading.Event()
        self._lock = threading.Lock()
        self._sock = None
        self.status, self.balance, self.addr = "waiting", None, None
        self._thread = threading.Thread(target=self._run, daemon=True, name="sc-telemetry")

    def start(self):
        self._thread.start()

    def stop(self):
        self._stop.set()
        with self._lock:
            sock, self._sock = self._sock, None
        if sock is not None:
            try:
                sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            try:
                sock.close()
            except OSError:
                pass

    def snapshot(self):
        with self._lock:
            return {"status": self.status, "balance": self.balance, "addr": self.addr}

    def _set(self, **kw):
        with self._lock:
            for k, v in kw.items():
                setattr(self, k, v)

    def _folder(self):
        try:
            return (self._folder_supplier() or "").strip()
        except Exception:
            return ""

    def _run(self):
        while not self._stop.is_set():
            folder = self._folder()
            if not folder or not os.path.isdir(folder):
                self._set(status="nofolder", addr=None)
                self._stop.wait(3)
                continue
            text, missing = read_user_cfg(folder)
            if missing:
                self._set(status="off", addr=None)
                self._stop.wait(3)
                continue
            was_live = False
            for addr in telemetry_addresses(text):
                if self._stop.is_set():
                    break
                try:
                    established = self._stream(addr)
                except (OSError, ValueError):
                    established = False
                if established:  # it was the game's stream; retry it after a short pause
                    was_live = True
                    break
            self._set(status="waiting", addr=None)
            self._stop.wait(1 if was_live else 3)

    def _recv_exact(self, sock, n, tick=False):
        """Exactly n bytes, or None on a tick timeout (only when tick=True: a quiet spell
        between frames, so the caller can decide the stream has gone stale)."""
        out = bytearray()
        while len(out) < n:
            try:
                part = sock.recv(n - len(out))
            except socket.timeout:
                if tick and not out:
                    return None
                if self._stop.is_set():
                    raise ConnectionError("stopped")
                continue
            if not part:
                raise ConnectionError("stream closed")
            out += part
        return bytes(out)

    def _stream(self, addr):
        host, _, port = addr.rpartition(":")
        sock = socket.create_connection((host or addr, int(port) if port.isdigit() else 50051), timeout=2)
        with self._lock:
            self._sock = sock
        try:
            sock.settimeout(5)
            settings = struct.pack(">HI", 0x3, 1 << 20)  # INITIAL_WINDOW_SIZE 1 MiB
            window = struct.pack(">I", 8 << 20)
            request = b"\x00" + (0).to_bytes(4, "big")  # gRPC frame: uncompressed, empty request
            sock.sendall(PREFACE + _frame(FT_SETTINGS, 0, 0, settings) + _request_head(addr)
                         + _frame(FT_DATA, 0x1, 1, request)  # END_STREAM: request is complete
                         + _frame(0x8, 0, 0, window) + _frame(0x8, 0, 1, window))
            self._set(status="connected", addr=addr)
            established, buf, last_frame = False, bytearray(), time.time()
            while not self._stop.is_set():
                head = self._recv_exact(sock, 9, tick=True)
                if head is None:  # 5 quiet seconds
                    if time.time() - last_frame > 30:
                        return established
                    continue
                length = int.from_bytes(head[:3], "big")
                ftype, flags = head[3], head[4]
                stream_id = int.from_bytes(head[5:9], "big") & 0x7FFFFFFF
                if length > 16 << 20:
                    raise ConnectionError("frame too large")
                payload = self._recv_exact(sock, length) if length else b""
                last_frame = time.time()
                if ftype == FT_SETTINGS and not flags & 0x1:
                    sock.sendall(_frame(FT_SETTINGS, 0x1, 0))
                elif ftype == FT_PING and not flags & 0x1:
                    sock.sendall(_frame(FT_PING, 0x1, 0, payload))
                elif ftype == FT_DATA and stream_id == 1:
                    established = True
                    buf += payload
                    while len(buf) >= 5:
                        mlen = int.from_bytes(buf[1:5], "big")
                        if len(buf) < 5 + mlen:
                            break
                        balance = uec_balance_from_message(bytes(buf[5:5 + mlen]))
                        del buf[:5 + mlen]
                        if balance is not None:
                            self._set(status="live", balance=balance)
                elif ftype == FT_HEADERS and stream_id == 1:
                    established = True
                    if flags & 0x1:  # END_STREAM: trailers - the call is over
                        return established
                elif ftype == FT_GOAWAY:
                    return established
            return established
        finally:
            with self._lock:
                if self._sock is sock:
                    self._sock = None
            try:
                sock.close()
            except OSError:
                pass
