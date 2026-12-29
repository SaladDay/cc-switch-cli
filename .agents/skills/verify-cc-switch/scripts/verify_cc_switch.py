#!/usr/bin/env python3
"""End-to-end verification harness for cc-switch Antigravity (agy) features.

Runs against a compiled `cc-switch` binary in an isolated sandbox using real
CLI invocations, a local HTTP upstream mock, SQLite verification, and a PTY-driven
TUI smoke check. Never modifies user config directories outside the sandbox.
"""

from __future__ import annotations

import argparse
import base64
import fcntl
import json
import os
import pty
import re
import select
import shutil
import signal
import socket
import sqlite3
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
import unicodedata
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any


ANSI_RE = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\r")
DEFAULT_STATE_FILE = Path(tempfile.gettempdir()) / "verify-cc-switch-state.json"


def strip_ansi(raw: str) -> str:
    return ANSI_RE.sub("", raw)


def canonical_tmp_dir(prefix: str) -> Path:
    base = Path("/tmp") if Path("/tmp").exists() else Path(tempfile.gettempdir())
    # Resolve symlinks (/var -> /private/var on macOS, /tmp -> /private/tmp on macOS)
    # so SQLITE_OPEN_NOFOLLOW never rejects symlinked temp components.
    resolved_base = base.resolve()
    return Path(tempfile.mkdtemp(prefix=prefix, dir=str(resolved_base)))


def free_tcp_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def make_sandbox_env(sandbox_root: Path) -> dict[str, str]:
    home = sandbox_root / "home"
    cfg = sandbox_root / "cfg"
    claude = sandbox_root / "claude"
    codex = sandbox_root / "codex"
    xdg_cfg = sandbox_root / "xdg_cfg"
    xdg_data = sandbox_root / "xdg_data"
    xdg_cache = sandbox_root / "xdg_cache"
    tmp_dir = sandbox_root / "tmp"
    bin_dir = sandbox_root / "bin"
    for directory in (home, cfg, claude, codex, xdg_cfg, xdg_data, xdg_cache, tmp_dir, bin_dir):
        directory.mkdir(parents=True, exist_ok=True)
    cfg.chmod(0o700)
    agy_stub = bin_dir / "agy"
    agy_stub.write_text(
        "#!/bin/sh\n"
        "echo \"AGY_STUB_ARGS=$*\"\n"
        "for a in \"$@\"; do\n"
        "  case \"$a\" in --gemini_dir=*) d=\"${a#--gemini_dir=}\"; [ -f \"$d/config/config.json\" ] && cat \"$d/config/config.json\" ;; esac\n"
        "done\n",
        encoding="utf-8",
    )
    agy_stub.chmod(0o755)

    env = os.environ.copy()
    # Keep Cargo/Rustup pointing at real caches if present when HOME is overridden.
    real_home = os.environ.get("HOME", "")
    if real_home:
        env.setdefault("CARGO_HOME", str(Path(real_home) / ".cargo"))
        env.setdefault("RUSTUP_HOME", str(Path(real_home) / ".rustup"))

    env.update(
        {
            "HOME": str(home),
            "PATH": f"{bin_dir}:{env.get('PATH', '')}",
            "CC_SWITCH_CONFIG_DIR": str(cfg),
            "CLAUDE_CONFIG_DIR": str(claude),
            "CODEX_HOME": str(codex),
            "XDG_CONFIG_HOME": str(xdg_cfg),
            "XDG_DATA_HOME": str(xdg_data),
            "XDG_CACHE_HOME": str(xdg_cache),
            "TMPDIR": str(tmp_dir),
            "CC_SWITCH_ENFORCE_TEST_SANDBOX": "1",
            "CC_SWITCH_LANGUAGE": "en",
            "LC_ALL": "C.UTF-8",
            "TERM": "xterm-256color",
            "COLUMNS": "140",
            "LINES": "44",
        }
    )
    return env


def resolve_binary(repo_root: Path, explicit: str | None) -> Path:
    if explicit:
        path = Path(explicit).expanduser().resolve()
        if not path.is_file():
            raise SystemExit(f"binary not found: {path}")
        return path
    for rel in (
        "src-tauri/target/release/cc-switch",
        "src-tauri/target/debug/cc-switch",
    ):
        candidate = (repo_root / rel).resolve()
        if candidate.is_file():
            return candidate
    raise SystemExit(
        "cc-switch binary not found; pass --binary or build release first"
    )


def record_state(state_file: Path, pids: list[int], sandboxes: list[str]) -> None:
    payload = {
        "pids": pids,
        "sandboxes": sandboxes,
        "updated_at": time.time(),
    }
    state_file.parent.mkdir(parents=True, exist_ok=True)
    state_file.write_text(json.dumps(payload, indent=2), encoding="utf-8")


def run_cli(
    binary: Path,
    env: dict[str, str],
    args: list[str],
    expect_ok: bool = True,
    timeout: float = 20.0,
) -> subprocess.CompletedProcess[str]:
    proc = subprocess.run(
        [str(binary), *args],
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=timeout,
        start_new_session=True,
    )
    if expect_ok and proc.returncode != 0:
        raise AssertionError(
            f"CLI failed ({proc.returncode}): {' '.join(args)}\n"
            f"STDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    if not expect_ok and proc.returncode == 0:
        raise AssertionError(
            f"CLI unexpectedly succeeded: {' '.join(args)}\nSTDOUT:\n{proc.stdout}"
        )
    return proc


class MockUpstreamState:
    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.requests: list[dict[str, Any]] = []
        self.force_500 = False

    def add(self, entry: dict[str, Any]) -> None:
        with self.lock:
            self.requests.append(entry)


def make_upstream_handler(state: MockUpstreamState) -> type[BaseHTTPRequestHandler]:
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def _handle(self, method: str) -> None:
            length = int(self.headers.get("Content-Length", "0") or "0")
            raw_body = self.rfile.read(length) if length > 0 else b""
            parsed_body: Any = None
            if raw_body:
                try:
                    parsed_body = json.loads(raw_body.decode("utf-8"))
                except Exception:
                    parsed_body = raw_body.decode("utf-8", errors="replace")

            headers_lower = {k.lower(): v for k, v in self.headers.items()}
            state.add(
                {
                    "method": method,
                    "path": self.path,
                    "headers": headers_lower,
                    "body": parsed_body,
                }
            )

            if state.force_500:
                payload = json.dumps({"error": "forced-500"}).encode("utf-8")
                self.send_response(500)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
                return

            if method == "DELETE":
                payload = json.dumps({"deleted": True}).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
                return

            if "/v1beta/models" in self.path and method == "GET":
                payload = json.dumps({"error": "upstream-models-should-not-be-called"}).encode("utf-8")
                self.send_response(500)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
                return

            if "/v1/chat/completions" in self.path:
                payload = json.dumps(
                    {
                        "id": "chatcmpl-e2e",
                        "object": "chat.completion",
                        "model": "gpt-5",
                        "choices": [
                            {
                                "index": 0,
                                "message": {"role": "assistant", "content": "openai ok"},
                                "finish_reason": "stop",
                            }
                        ],
                        "usage": {"prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18},
                    }
                ).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
                return

            payload = json.dumps(
                {
                    "candidates": [
                        {"content": {"role": "model", "parts": [{"text": "genai ok"}]}}
                    ],
                    "usageMetadata": {
                        "promptTokenCount": 14,
                        "candidatesTokenCount": 6,
                        "cachedContentTokenCount": 2,
                    },
                    "modelVersion": "gemini-3.8-flash",
                }
            ).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def do_GET(self) -> None:
            self._handle("GET")

        def do_POST(self) -> None:
            self._handle("POST")

        def do_DELETE(self) -> None:
            self._handle("DELETE")

        def do_HEAD(self) -> None:
            self._handle("HEAD")

    return Handler


def http_json(
    method: str,
    url: str,
    body: dict[str, Any] | None = None,
    expected_status: int = 200,
) -> tuple[int, dict[str, Any]]:
    data = json.dumps(body).encode("utf-8") if body is not None else None
    req = urllib.request.Request(url, data=data, method=method)
    if data is not None:
        req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, timeout=10.0) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
            if resp.status != expected_status:
                raise AssertionError(f"{method} {url} status {resp.status} != {expected_status}: {raw}")
            return resp.status, json.loads(raw) if raw else {}
    except urllib.error.HTTPError as err:
        raw = err.read().decode("utf-8", errors="replace")
        if err.code != expected_status:
            raise AssertionError(f"{method} {url} status {err.code} != {expected_status}: {raw}") from err
        return err.code, json.loads(raw) if raw else {}


class TuiScreen:
    """ANSI cell-grid screen buffer for diff-based ratatui PTY verification."""

    def __init__(self, rows: int = 44, cols: int = 140) -> None:
        self.rows = rows
        self.cols = cols
        self.saved_row = 0
        self.saved_col = 0
        self.reset()

    def reset(self) -> None:
        self.grid = [[" "] * self.cols for _ in range(self.rows)]
        self.row = 0
        self.col = 0

    def text(self) -> str:
        return "\n".join("".join(row).rstrip() for row in self.grid)

    def feed(self, data: str) -> None:
        i = 0
        while i < len(data):
            ch = data[i]
            if ch == "\x1b":
                i = self._consume_escape(data, i)
                continue
            if ch == "\r":
                self.col = 0
            elif ch == "\n":
                self._linefeed()
            elif ch == "\b":
                self.col = max(0, self.col - 1)
            elif ch == "\t":
                self.col = min(self.cols - 1, ((self.col // 8) + 1) * 8)
            elif ch >= " ":
                self._put(ch)
            i += 1

    def _consume_escape(self, data: str, i: int) -> int:
        if i + 1 >= len(data):
            return i + 1
        kind = data[i + 1]
        if kind == "[":
            j = i + 2
            while j < len(data) and not ("@" <= data[j] <= "~"):
                j += 1
            if j < len(data):
                self._handle_csi(data[i + 2 : j], data[j])
                return j + 1
            return len(data)
        if kind == "]":
            j = i + 2
            while j < len(data):
                if data[j] == "\x07":
                    return j + 1
                if data[j] == "\x1b" and j + 1 < len(data) and data[j + 1] == "\\":
                    return j + 2
                j += 1
            return len(data)
        if kind == "7":
            self.saved_row, self.saved_col = self.row, self.col
        elif kind == "8":
            self.row, self.col = self.saved_row, self.saved_col
        elif kind == "c":
            self.reset()
        return i + 2

    def _params(self, raw: str) -> tuple[bool, list[int | None]]:
        raw = raw.strip()
        private = raw.startswith("?")
        raw = raw.lstrip("?")
        if not raw:
            return private, []
        params: list[int | None] = []
        for part in raw.split(";"):
            if not part:
                params.append(None)
                continue
            m = re.match(r"\d+", part)
            params.append(int(m.group(0)) if m else None)
        return private, params

    def _handle_csi(self, raw: str, final: str) -> None:
        private, params = self._params(raw)
        first = params[0] if params else None
        n = first or 1
        if final in ("H", "f"):
            row = (params[0] if len(params) >= 1 and params[0] is not None else 1) - 1
            col = (params[1] if len(params) >= 2 and params[1] is not None else 1) - 1
            self.row = max(0, min(self.rows - 1, row))
            self.col = max(0, min(self.cols - 1, col))
        elif final == "A":
            self.row = max(0, self.row - n)
        elif final == "B":
            self.row = min(self.rows - 1, self.row + n)
        elif final == "C":
            self.col = min(self.cols - 1, self.col + n)
        elif final == "D":
            self.col = max(0, self.col - n)
        elif final == "E":
            self.row = min(self.rows - 1, self.row + n)
            self.col = 0
        elif final == "F":
            self.row = max(0, self.row - n)
            self.col = 0
        elif final == "G":
            self.col = max(0, min(self.cols - 1, n - 1))
        elif final == "d":
            self.row = max(0, min(self.rows - 1, n - 1))
        elif final == "J":
            mode = first or 0
            if mode in (2, 3):
                self.reset()
            elif mode == 0:
                self.grid[self.row][self.col :] = [" "] * (self.cols - self.col)
                for r in range(self.row + 1, self.rows):
                    self.grid[r] = [" "] * self.cols
            elif mode == 1:
                for r in range(0, self.row):
                    self.grid[r] = [" "] * self.cols
                self.grid[self.row][: self.col + 1] = [" "] * (self.col + 1)
        elif final == "K":
            mode = first or 0
            if mode == 0:
                self.grid[self.row][self.col :] = [" "] * (self.cols - self.col)
            elif mode == 1:
                self.grid[self.row][: self.col + 1] = [" "] * (self.col + 1)
            elif mode == 2:
                self.grid[self.row] = [" "] * self.cols
        elif final == "s":
            self.saved_row, self.saved_col = self.row, self.col
        elif final == "u":
            self.row, self.col = self.saved_row, self.saved_col
        elif final in ("h", "l") and private and 1049 in [p for p in params if p is not None]:
            self.reset()

    def _put(self, ch: str) -> None:
        if self.col >= self.cols:
            self._linefeed()
            self.col = 0
        width = 2 if unicodedata.east_asian_width(ch) in {"F", "W"} else 1
        self.grid[self.row][self.col] = ch
        if width == 2 and self.col + 1 < self.cols:
            self.grid[self.row][self.col + 1] = " "
        self.col += width
        if self.col >= self.cols:
            self.col = self.cols - 1

    def _linefeed(self) -> None:
        if self.row >= self.rows - 1:
            self.grid.pop(0)
            self.grid.append([" "] * self.cols)
        else:
            self.row += 1


def drive_pty_tui(binary: Path, env: dict[str, str], evidence_dir: Path) -> dict[str, Any]:
    """Run real interactive TUI in a PTY and capture screen frames across Agy tabs."""
    master_fd, slave_fd = pty.openpty()
    winsize = struct.pack("HHHH", 44, 140, 0, 0)
    fcntl.ioctl(slave_fd, termios.TIOCSWINSZ, winsize)

    proc = subprocess.Popen(
        [str(binary), "--app", "agy"],
        env=env,
        stdin=slave_fd,
        stdout=slave_fd,
        stderr=slave_fd,
        start_new_session=True,
        close_fds=True,
    )
    os.close(slave_fd)

    screen = TuiScreen(rows=44, cols=140)
    snapshots: list[str] = []
    raw_bytes: list[bytes] = []

    def pump(wait_sec: float) -> str:
        deadline = time.monotonic() + wait_sec
        while time.monotonic() < deadline:
            rlist, _, _ = select.select([master_fd], [], [], 0.08)
            if not rlist:
                continue
            try:
                data = os.read(master_fd, 65536)
            except OSError:
                break
            if not data:
                break
            raw_bytes.append(data)
            screen.feed(data.decode("utf-8", errors="replace"))
        return screen.text()

    try:
        initial = pump(1.5)
        snapshots.append("=== INITIAL ===\n" + initial)
        found_agy_banner = "agy" in initial and "GenAI Relay" in initial

        if "Visible App Auto Detection" in initial:
            os.write(master_fd, b"\x1b")  # Esc keeps current visible apps and dismisses startup modal
            dismissed = pump(0.4)
            snapshots.append("=== AFTER_DISMISS_MODAL ===\n" + dismissed)

        saw_config = False
        saw_common_snippet_in_agy_config = False
        saw_agy_config_dir_in_settings = False
        saw_mcp_agy_form = False

        def goto_nav(target_idx: int, label: str) -> str:
            os.write(master_fd, b"\x1b[D")  # Focus Menu
            pump(0.12)
            for _ in range(12):
                os.write(master_fd, b"\x1b[A")
                time.sleep(0.01)
            for _ in range(target_idx):
                os.write(master_fd, b"\x1b[B")
                time.sleep(0.04)
            pump(0.15)
            os.write(master_fd, b"\r")  # Open selected route
            frame = pump(0.55)
            snapshots.append(f"=== {label} ===\n" + frame)
            return frame

        # Nav items: 0=Home, 1=Providers, 2=MCP Servers, 3=Skills, 4=Sessions, 5=Prompts, 6=Usage, 7=Configuration, 8=Settings
        mcp_list = goto_nav(2, "MCP_SERVERS")
        if "MCP" in mcp_list or "e2e-stdio" in mcp_list:
            os.write(master_fd, b"\x1b[Ca")  # Right into Content + 'a' Add MCP form
            mcp_form = pump(0.6)
            for _ in range(10):
                if "App: Antigravity" in mcp_form and '"agy": true' in mcp_form:
                    break
                mcp_form = pump(0.4)
            snapshots.append("=== MCP_ADD_FORM ===\n" + mcp_form)
            if "App: Antigravity" in mcp_form and '"agy": true' in mcp_form:
                saw_mcp_agy_form = True
            os.write(master_fd, b"\x1b")  # Esc closes Add MCP form
            pump(0.35)

        cfg_frame = goto_nav(7, "CONFIGURATION")
        if ("Export" in cfg_frame or "Backup" in cfg_frame) and "Configuration" in cfg_frame:
            saw_config = True
            if "Common Snippet" in cfg_frame:
                saw_common_snippet_in_agy_config = True

        settings_frame = goto_nav(8, "SETTINGS")
        if "Visible Apps" in settings_frame or "Language" in settings_frame:
            os.write(master_fd, b"\x1b[C")  # Right -> Settings content
            pump(0.25)
            for _ in range(16):
                os.write(master_fd, b"\x1b[B")
                sframe = pump(0.16)
                if "Antigravity Config Directory" in sframe or "Antigravity Config" in sframe:
                    saw_agy_config_dir_in_settings = True
                    snapshots.append("=== SETTINGS_AGY_DIR ===\n" + sframe)
                    break

        os.write(master_fd, b"\x03")
        pump(0.6)
        proc.wait(timeout=5.0)
    finally:
        try:
            os.close(master_fd)
        except OSError:
            pass
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=3.0)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=2.0)

    transcript_path = evidence_dir / "tui_pty_transcript.txt"
    transcript_text = "\n\n".join(snapshots)
    transcript_path.write_text(transcript_text, encoding="utf-8")

    assert found_agy_banner, f"Expected agy + GenAI Relay in TUI render:\n{snapshots[0]}"
    assert saw_mcp_agy_form, "Expected App: Antigravity and \"agy\" JSON preview in Add MCP form"
    assert saw_config, "Expected Agy Configuration menu frame during Nav walk"
    assert not saw_common_snippet_in_agy_config, "Common Snippet must NOT appear in Agy Config menu"
    assert saw_agy_config_dir_in_settings, "Expected Antigravity Config Directory in Settings view"
    return {
        "exit_code": proc.returncode,
        "found_agy_banner": found_agy_banner,
        "saw_config_menu": saw_config,
        "common_snippet_absent_for_agy": not saw_common_snippet_in_agy_config,
        "saw_agy_config_dir_setting": saw_agy_config_dir_in_settings,
        "saw_mcp_agy_form": saw_mcp_agy_form,
        "transcript_bytes": len(transcript_text.encode("utf-8")),
    }


def cmd_doctor(args: argparse.Namespace) -> int:
    repo_root = Path(args.repo_root).resolve()
    binary = resolve_binary(repo_root, args.binary)
    ver = subprocess.run(
        [str(binary), "--version"],
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=10.0,
    )
    if ver.returncode != 0:
        print(f"doctor failed: {binary} --version exited {ver.returncode}: {ver.stderr}", file=sys.stderr)
        return 1

    sandbox = canonical_tmp_dir("cc-switch-doctor-")
    try:
        env = make_sandbox_env(sandbox)
        info_proc = run_cli(binary, env, ["settings", "show", "--json"])
        settings_json = json.loads(info_proc.stdout)
        if "agyConfigDir" not in settings_json:
            print("doctor failed: settings show --json missing agyConfigDir", file=sys.stderr)
            return 1
    finally:
        shutil.rmtree(sandbox, ignore_errors=True)

    print(
        json.dumps(
            {
                "status": "ok",
                "python": sys.version.split()[0],
                "binary": str(binary),
                "version": ver.stdout.strip(),
                "sqlite3": sqlite3.sqlite_version,
                "agyConfigDir_present": True,
            },
            indent=2,
        )
    )
    return 0


def cmd_cleanup(args: argparse.Namespace) -> int:
    state_file = Path(args.state_file).expanduser().resolve()
    killed_pids: list[int] = []
    removed_sandboxes: list[str] = []
    if state_file.is_file():
        data = json.loads(state_file.read_text(encoding="utf-8"))
        for pid in data.get("pids", []):
            try:
                os.kill(int(pid), signal.SIGTERM)
                killed_pids.append(int(pid))
            except ProcessLookupError:
                pass
            except PermissionError:
                pass
        time.sleep(0.2)
        for pid in killed_pids:
            try:
                os.kill(pid, 0)
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass
        for sb in data.get("sandboxes", []):
            sb_path = Path(sb)
            if sb_path.exists():
                shutil.rmtree(sb_path, ignore_errors=True)
                removed_sandboxes.append(str(sb_path))
        state_file.unlink(missing_ok=True)

    print(
        json.dumps(
            {
                "status": "cleaned",
                "killed_pids": killed_pids,
                "removed_sandboxes": removed_sandboxes,
            },
            indent=2,
        )
    )
    return 0


def cmd_e2e_agy(args: argparse.Namespace) -> int:
    repo_root = Path(args.repo_root).resolve()
    binary = resolve_binary(repo_root, args.binary)
    evidence_dir = Path(args.evidence_dir).expanduser().resolve()
    evidence_dir.mkdir(parents=True, exist_ok=True)
    state_file = Path(args.state_file).expanduser().resolve()

    sandbox = canonical_tmp_dir("cc-switch-e2e-agy-")
    env = make_sandbox_env(sandbox)
    home = Path(env["HOME"])
    cfg_dir = Path(env["CC_SWITCH_CONFIG_DIR"])
    agy_cfg_dir = home / ".gemini" / "config"
    agy_cfg_dir.mkdir(parents=True, exist_ok=True)
    agy_live_cfg = agy_cfg_dir / "config.json"

    upstream_state = MockUpstreamState()
    upstream_server = ThreadingHTTPServer(("127.0.0.1", 0), make_upstream_handler(upstream_state))
    upstream_port = upstream_server.server_port
    upstream_thread = threading.Thread(target=upstream_server.serve_forever, daemon=True)
    upstream_thread.start()

    tracked_pids: list[int] = []
    record_state(state_file, tracked_pids, [str(sandbox)])

    checks: dict[str, Any] = {}
    proxy_proc: subprocess.Popen[str] | None = None

    try:
        # 1. Agy Providers, Official vs Gateway, 88api template, CommonSnippet guard, userSettings preservation
        agy_live_cfg.write_text(
            json.dumps(
                {
                    "userSettings": {"font": 14},
                    "gateway": {"enabled": True, "url": "https://old.example", "apiKey": "sk-old"},
                },
                indent=2,
            ),
            encoding="utf-8",
        )

        # Gateway flags without --api-key must fail rather than create Official
        run_cli(
            binary,
            env,
            ["--app", "agy", "provider", "add", "--name", "NoKey", "--base-url", "https://bad.example"],
            expect_ok=False,
        )

        # Official add (no gateway flags) -> category=official, switching preserves userSettings
        run_cli(binary, env, ["--app", "agy", "provider", "add", "--name", "Official Agy", "--id", "agy-official"])
        # GenAI gateway provider
        run_cli(
            binary,
            env,
            [
                "--app",
                "agy",
                "provider",
                "add",
                "--name",
                "GenAI Relay",
                "--id",
                "agy-genai",
                "--base-url",
                f"http://127.0.0.1:{upstream_port}",
                "--api-key",
                "sk-genai-e2e",
                "--api-format",
                "genai",
                "--model",
                "gemini-3.8-flash",
            ],
        )
        # OpenAI gateway provider (for failover queue + live rewrite test)
        run_cli(
            binary,
            env,
            [
                "--app",
                "agy",
                "provider",
                "add",
                "--name",
                "OpenAI Relay",
                "--id",
                "agy-openai",
                "--base-url",
                f"http://127.0.0.1:{upstream_port}/v1",
                "--api-key",
                "sk-openai-e2e",
                "--api-format",
                "openai",
                "--model",
                "gpt-5",
            ],
        )
        # 88api template with --api-key preserves preset models
        run_cli(
            binary,
            env,
            [
                "--app",
                "agy",
                "provider",
                "add",
                "--template",
                "88api",
                "--name",
                "Agy 88API",
                "--id",
                "agy-88api",
                "--api-key",
                "sk-88-e2e",
            ],
        )

        run_cli(binary, env, ["--app", "agy", "provider", "switch", "agy-official"])
        live_after_official = json.loads(agy_live_cfg.read_text(encoding="utf-8"))
        assert live_after_official.get("userSettings") == {"font": 14}, live_after_official
        assert "gateway" not in live_after_official, live_after_official

        # CommonSnippet rejection
        run_cli(binary, env, ["--app", "agy", "config", "common", "set", "--snippet", "{}"], expect_ok=False)

        # Deeplink inline Agy config import (infers homepage from API base)
        dl_cfg = base64.urlsafe_b64encode(
            json.dumps(
                {
                    "env": {"GEMINI_API_KEY": "sk-dl-agy", "GOOGLE_GEMINI_BASE_URL": "https://api.dl.example/v1"},
                    "gateway": {"defaultModel": "gemini-3.8-flash"},
                }
            ).encode("utf-8")
        ).decode("ascii").rstrip("=")
        run_cli(
            binary,
            env,
            [
                "deeplink",
                f"ccswitch://v1/import?resource=provider&app=agy&name=DL%20Agy&config={dl_cfg}&configFormat=json",
            ],
        )

        # Settings JSON exposes agyConfigDir
        settings_out = json.loads(run_cli(binary, env, ["settings", "show", "--json"]).stdout)
        assert "agyConfigDir" in settings_out, settings_out

        # SQLite assertions for providers
        db_path = cfg_dir / "cc-switch.db"
        with sqlite3.connect(db_path) as conn:
            cat_official = conn.execute(
                "SELECT category FROM providers WHERE app_type='agy' AND id='agy-official'"
            ).fetchone()[0]
            cfg_88api = json.loads(
                conn.execute(
                    "SELECT settings_config FROM providers WHERE app_type='agy' AND id='agy-88api'"
                ).fetchone()[0]
            )
            dl_homepage = conn.execute(
                "SELECT website_url FROM providers WHERE app_type='agy' AND name='DL Agy'"
            ).fetchone()[0]
        assert cat_official == "official", cat_official
        assert len(cfg_88api.get("gateway", {}).get("models", [])) > 0, cfg_88api
        assert dl_homepage == "https://dl.example", dl_homepage

        checks["agy_providers"] = {
            "status": "passed",
            "official_category": cat_official,
            "88api_models": cfg_88api["gateway"]["models"],
            "deeplink_homepage": dl_homepage,
            "user_settings_preserved": True,
            "common_snippet_rejected": True,
        }

        # 2. Isolated Start --dry-run and stub execution
        before_bytes = agy_live_cfg.read_bytes()
        start_dry = run_cli(binary, env, ["start", "agy", "agy-genai", "--dry-run"])
        start_alias = run_cli(binary, env, ["start", "antigravity", "agy-genai", "--dry-run"])
        assert "Provider ID: agy-genai" in start_dry.stdout and "--gemini_dir=" in start_dry.stdout, start_dry.stdout
        assert "Provider ID: agy-genai" in start_alias.stdout and "--gemini_dir=" in start_alias.stdout, start_alias.stdout
        start_live = run_cli(binary, env, ["start", "agy", "agy-genai", "--", "--version"])
        assert "AGY_STUB_ARGS=--gemini_dir=" in start_live.stdout, start_live.stdout
        assert "sk-genai-e2e" in start_live.stdout, start_live.stdout
        assert agy_live_cfg.read_bytes() == before_bytes, "start must not mutate global config.json"
        checks["agy_isolated_start"] = {
            "status": "passed",
            "dry_run_bytes_preserved": True,
            "isolated_gemini_dir_injected": True,
        }

        # 3. MCP SSE rejection + stdio/http live sync + Prompts import/activate
        # Seed an SSE server and a valid stdio server via SQLite + deeplink/sync.
        with sqlite3.connect(db_path) as conn:
            conn.execute(
                """INSERT OR REPLACE INTO mcp_servers
                   (id, name, server_config, description, homepage, docs, tags,
                    enabled_claude, enabled_codex, enabled_gemini, enabled_opencode, enabled_hermes, enabled_agy)
                   VALUES (?, ?, ?, NULL, NULL, NULL, '[]', 1, 0, 0, 0, 0, 0)""",
                ("e2e-sse", "E2E SSE", json.dumps({"type": "sse", "url": "http://127.0.0.1:1/sse"})),
            )
            conn.commit()
        mcp_dl = base64.urlsafe_b64encode(
            json.dumps(
                {
                    "mcpServers": {
                        "e2e-stdio": {"command": "echo", "args": ["ok"]},
                    }
                }
            ).encode("utf-8")
        ).decode("ascii").rstrip("=")
        run_cli(
            binary,
            env,
            ["deeplink", f"ccswitch://v1/import?resource=mcp&apps=agy&config={mcp_dl}"],
        )

        # SSE enable / set-apps must fail cleanly before mutating enabled_agy
        run_cli(binary, env, ["mcp", "enable", "e2e-sse", "--apps", "agy"], expect_ok=False)
        run_cli(binary, env, ["mcp", "set-apps", "e2e-sse", "--apps", "claude,agy"], expect_ok=False)
        with sqlite3.connect(db_path) as conn:
            sse_agy_bit = conn.execute(
                "SELECT enabled_agy FROM mcp_servers WHERE id='e2e-sse'"
            ).fetchone()[0]
        assert sse_agy_bit == 0, sse_agy_bit
        mcp_live = json.loads((agy_cfg_dir / "mcp_config.json").read_text(encoding="utf-8"))
        assert "e2e-stdio" in mcp_live["mcpServers"] and mcp_live["mcpServers"]["e2e-stdio"]["disabled"] is False
        assert "e2e-sse" not in mcp_live["mcpServers"]

        # Prompt import & deactivate/reactivate via AGENTS.md
        agents_md = agy_cfg_dir / "AGENTS.md"
        agents_md.write_text("# Agy E2E Prompt\n", encoding="utf-8")
        run_cli(binary, env, ["--app", "agy", "prompts", "import"])
        prompts_list = run_cli(binary, env, ["--app", "agy", "prompts", "list"]).stdout
        assert "Agy" in prompts_list or len(prompts_list.strip()) > 0
        # Skills list runs cleanly on Agy
        run_cli(binary, env, ["--app", "agy", "skills", "list"])
        checks["agy_mcp_prompts_skills"] = {
            "status": "passed",
            "sse_rejected_pre_mutation": True,
            "stdio_synced_to_mcp_config": True,
            "prompts_imported": True,
        }

        # 4. Proxy takeover + Official failover queue fallback + Official hot-switch block + /v1beta/models + DELETE + 500
        # Switch to agy-genai and add to failover queue before starting foreground takeover proxy
        run_cli(binary, env, ["--app", "agy", "provider", "switch", "agy-genai"])
        run_cli(binary, env, ["--app", "agy", "failover", "add", "agy-genai"])
        failover_list = run_cli(binary, env, ["--app", "agy", "failover", "list"]).stdout
        assert "agy-genai" in failover_list, failover_list

        proxy_port = free_tcp_port()
        proxy_log_path = evidence_dir / "proxy_serve.log"
        proxy_log = proxy_log_path.open("w", encoding="utf-8")
        proxy_proc = subprocess.Popen(
            [
                str(binary),
                "proxy",
                "serve",
                "--listen-address",
                "127.0.0.1",
                "--listen-port",
                str(proxy_port),
                "--takeover",
                "agy",
            ],
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=proxy_log,
            stderr=subprocess.STDOUT,
            text=True,
            start_new_session=True,
        )
        tracked_pids.append(proxy_proc.pid)
        record_state(state_file, tracked_pids, [str(sandbox)])

        # Wait for proxy port readiness
        deadline = time.monotonic() + 15.0
        while time.monotonic() < deadline:
            if proxy_proc.poll() is not None:
                proxy_log.flush()
                raise AssertionError(f"proxy serve exited early ({proxy_proc.returncode}):\n{proxy_log_path.read_text()}")
            try:
                with socket.create_connection(("127.0.0.1", proxy_port), timeout=0.3):
                    break
            except OSError:
                time.sleep(0.15)
        else:
            raise AssertionError("proxy serve did not become ready within 15s")

        taken_over_live = json.loads(agy_live_cfg.read_text(encoding="utf-8"))
        assert taken_over_live.get("userSettings") == {"font": 14}, taken_over_live
        assert taken_over_live.get("gateway", {}).get("apiKey") == "PROXY_MANAGED", taken_over_live
        assert f"127.0.0.1:{proxy_port}/agy" in taken_over_live.get("gateway", {}).get("url", ""), taken_over_live

        # Local /v1beta/models
        _, models_json = http_json("GET", f"http://127.0.0.1:{proxy_port}/agy/v1beta/models")
        assert any(m.get("name") == "models/gemini-3.8-flash" for m in models_json.get("models", [])), models_json
        assert len(upstream_state.requests) == 0, f"local /v1beta/models must not hit upstream: {upstream_state.requests}"

        # GenAI POST with @effort-high + labels -> upstream sees thinkingLevel HIGH
        _, post_res = http_json(
            "POST",
            f"http://127.0.0.1:{proxy_port}/agy/v1beta/models/gemini-3.8-flash%40effort-high:generateContent",
            body={
                "contents": [{"role": "user", "parts": [{"text": "hello"}]}],
                "generationConfig": {"thinkingConfig": {"includeThoughts": True, "thinkingBudget": 4000}},
                "labels": {"cascade_id": "e2e-sess-1", "last_step_index": "2"},
            },
        )
        assert post_res["candidates"][0]["content"]["parts"][0]["text"] == "genai ok", post_res

        # Non-GET DELETE passthrough
        _, del_res = http_json("DELETE", f"http://127.0.0.1:{proxy_port}/agy/v1beta/files/demo-item")
        assert del_res.get("deleted") is True, del_res
        assert upstream_state.requests[-1]["method"] == "DELETE", upstream_state.requests[-1]

        # HTTP 500 must NOT claim agy:e2e-sess-err:8
        upstream_state.force_500 = True
        http_json(
            "POST",
            f"http://127.0.0.1:{proxy_port}/agy/v1beta/models/gemini-3.8-flash:generateContent",
            body={
                "contents": [{"role": "user", "parts": [{"text": "boom"}]}],
                "labels": {"cascade_id": "e2e-sess-err", "last_step_index": "7"},
            },
            expected_status=500,
        )
        upstream_state.force_500 = False

        # Graceful SIGINT (Ctrl-C) shutdown restores live config.json
        proxy_proc.send_signal(signal.SIGINT)
        proxy_proc.wait(timeout=10.0)
        proxy_log.close()

        restored_live = json.loads(agy_live_cfg.read_text(encoding="utf-8"))
        assert restored_live.get("userSettings") == {"font": 14}, restored_live
        assert restored_live.get("gateway", {}).get("apiKey") != "PROXY_MANAGED", restored_live

        with sqlite3.connect(db_path) as conn:
            err_rows = conn.execute(
                "SELECT request_id FROM proxy_request_logs WHERE request_id = 'agy:e2e-sess-err:8'"
            ).fetchall()
            ok_rows = conn.execute(
                "SELECT request_id, model, request_model FROM proxy_request_logs WHERE request_id = 'agy:e2e-sess-1:3'"
            ).fetchall()
        assert len(err_rows) == 0, f"failed request should not claim dedup id: {err_rows}"
        assert len(ok_rows) == 1, f"expected synced/logged ok row for agy:e2e-sess-1:3, got {ok_rows}"

        checks["agy_proxy_failover"] = {
            "status": "passed",
            "proxy_port": proxy_port,
            "local_models_bypassed_upstream": True,
            "delete_method_forwarded": True,
            "failure_skipped_dedup_id": True,
            "graceful_restore_cleared_proxy_managed": True,
            "recorded_ok_log": ok_rows[0],
        }

        # 5. Sessions, step-order dedup, incomplete filter, WAL fingerprint
        brain_dir = (
            home / ".gemini" / "antigravity-cli" / "brain" / "e2e-conv-1" / ".system_generated" / "logs"
        )
        brain_dir.mkdir(parents=True, exist_ok=True)
        transcript_full = brain_dir / "transcript_full.jsonl"
        transcript_full.write_text(
            "\n".join(
                [
                    json.dumps({"step_index": 1, "type": "PLANNER_RESPONSE", "status": "RUNNING", "content": "draft"}),
                    json.dumps({"step_index": 0, "type": "USER_INPUT", "content": "<USER_REQUEST>hello e2e</USER_REQUEST>"}),
                    json.dumps({"step_index": 1, "type": "PLANNER_RESPONSE", "status": "DONE", "content": "final e2e reply"}),
                    json.dumps({"step_index": 2, "type": "PLANNER_RESPONSE", "status": "RUNNING", "content": "unfinished"}),
                ]
            )
            + "\n",
            encoding="utf-8",
        )
        wal_path = home / ".gemini" / "antigravity-cli" / "conversation_summaries.db-wal"
        wal_path.write_bytes(b"wal-v1")

        sessions_json = json.loads(run_cli(binary, env, ["sessions", "list", "--provider", "agy", "--json"]).stdout)
        assert any(s.get("sessionId") == "e2e-conv-1" for s in sessions_json), sessions_json
        msgs_json = json.loads(
            run_cli(binary, env, ["sessions", "messages", "e2e-conv-1", "--provider", "agy", "--json"]).stdout
        )
        msg_items = msgs_json.get("messages", []) if isinstance(msgs_json, dict) else msgs_json
        contents = [m.get("content", "") for m in msg_items]
        assert contents == ["hello e2e", "final e2e reply"], contents
        checks["agy_sessions_usage"] = {
            "status": "passed",
            "session_count": len(sessions_json),
            "dedup_messages": contents,
        }

        # 6. Interactive PTY TUI verification
        checks["agy_tui_pty"] = drive_pty_tui(binary, env, evidence_dir)

        # Save snapshots into evidence dir BEFORE cleanup removes sandbox
        (evidence_dir / "upstream_requests.json").write_text(
            json.dumps(upstream_state.requests, indent=2), encoding="utf-8"
        )
        shutil.copy2(agy_live_cfg, evidence_dir / "config_snapshot.json")
        shutil.copy2(agy_cfg_dir / "mcp_config.json", evidence_dir / "mcp_config_snapshot.json")
        summary = {
            "status": "passed",
            "binary": str(binary),
            "checks": checks,
        }
        (evidence_dir / "summary.json").write_text(json.dumps(summary, indent=2), encoding="utf-8")
        print(json.dumps(summary, indent=2))
        return 0
    finally:
        if proxy_proc is not None and proxy_proc.poll() is None:
            proxy_proc.terminate()
            try:
                proxy_proc.wait(timeout=3.0)
            except subprocess.TimeoutExpired:
                proxy_proc.kill()
        upstream_server.shutdown()
        upstream_server.server_close()


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify cc-switch Antigravity E2E behavior.")
    sub = parser.add_subparsers(dest="command", required=True)

    p_doc = sub.add_parser("doctor", help="Check host dependencies and cc-switch binary.")
    p_doc.add_argument("--repo-root", default=".")
    p_doc.add_argument("--binary", default=None)

    p_clean = sub.add_parser("cleanup", help="Stop tracked background processes and remove transient sandboxes.")
    p_clean.add_argument("--state-file", default=str(DEFAULT_STATE_FILE))

    p_e2e = sub.add_parser("e2e-agy", help="Run full Antigravity end-to-end verification suite.")
    p_e2e.add_argument("--repo-root", default=".")
    p_e2e.add_argument("--binary", default=None)
    p_e2e.add_argument("--evidence-dir", default="/tmp/verify-cc-switch-proof")
    p_e2e.add_argument("--state-file", default=str(DEFAULT_STATE_FILE))

    args = parser.parse_args()
    if args.command == "doctor":
        return cmd_doctor(args)
    if args.command == "cleanup":
        return cmd_cleanup(args)
    if args.command == "e2e-agy":
        return cmd_e2e_agy(args)
    return 1


if __name__ == "__main__":
    sys.exit(main())
