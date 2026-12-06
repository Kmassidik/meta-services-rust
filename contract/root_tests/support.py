"""Helpers for the Root black-box tests: start a real Root (two listeners: operator and Agent), talk to it, no redirects followed."""
import http.client
import json
import os
import pathlib
import socket
import subprocess
import tempfile
import time
from contextlib import contextmanager

REPO = pathlib.Path(__file__).resolve().parents[2]
PACKAGE = REPO / "control-plane" / "arm64"
BINARY = pathlib.Path(os.environ["ROOT_BIN"]) if os.environ.get("ROOT_BIN") else REPO / "target" / "debug" / "metaservice-root"
START_WAIT_SECONDS = 15
REQUEST_SECONDS = 15


class CheckFailed(AssertionError):
    pass


def expect(condition, message):
    if not condition:
        raise CheckFailed(message)


ADMIN_USER = "admin"
ADMIN_PASSWORD = "correct horse battery"


class Reply:
    def __init__(self, status, headers, raw):
        self.status, self.headers, self.raw = status, headers, raw
        self.cookies = [value for name, value in headers if name.lower() == "set-cookie"]
        try:
            self.body = json.loads(raw) if raw else None
        except ValueError:
            self.body = None

    def header(self, name):
        return next((value for key, value in self.headers if key.lower() == name.lower()), None)


class RunningRoot:
    """A real Root process with its own database and env file, stopped when the check ends."""

    def __init__(self, binary=BINARY, env_text=None, env_mode=0o600, extra_args=None, process_env=None, cwd=None):
        self.binary = binary
        self.cwd = cwd
        self.process_env = process_env
        self.extra_args = extra_args if extra_args is not None else ["--ui-dir", tempfile.mkdtemp(prefix="ms-no-ui-")]
        self.dir = tempfile.mkdtemp(prefix="ms-root-")
        self.port = _free_port()
        self.agent_port = _free_port()
        self.base = f"http://localhost:{self.port}"
        self.agent_base = f"http://127.0.0.1:{self.agent_port}"
        env = env_text if env_text is not None else ""
        self.env_file = os.path.join(self.dir, "root.env")
        pathlib.Path(self.env_file).write_text(env)
        os.chmod(self.env_file, env_mode)
        self.process = None
        self.early_exit = (None, "")

    def start(self):
        args = [str(self.binary), "--env-file", self.env_file, "--db", os.path.join(self.dir, "root.sqlite3"),
                "--port", str(self.port), "--bind", "127.0.0.1", "--agent-port", str(self.agent_port), "--agent-bind", "127.0.0.1", "--public-url", self.base] + self.extra_args
        self.process = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=self.cwd, env={**os.environ, **(self.process_env or {})})
        self._wait_until_up()
        return self

    def _wait_until_up(self):
        deadline = time.time() + START_WAIT_SECONDS
        while time.time() < deadline:
            if self.process.poll() is not None:
                self.early_exit = (self.process.returncode, self.process.stderr.read().decode())
                raise CheckFailed(f"Root exited early: {self.early_exit[1][:300]}")
            if _port_open(self.port) and _port_open(self.agent_port):
                return
            time.sleep(0.05)
        self.process.kill()
        said = self.process.stderr.read().decode(errors="replace")[-400:]
        raise CheckFailed(f"Root did not start in time (ports {self.port} and {self.agent_port}); it said: {said!r}")

    def stop(self):
        if self.process and self.process.poll() is None:
            self.process.terminate()
            self.process.wait(timeout=5)

    def setup_token(self):
        """The first-run token, as the operator finds it: ROOT_SETUP_TOKEN in the env file (the Root writes one there when the file has none)."""
        for line in pathlib.Path(self.env_file).read_text().splitlines():
            if line.startswith("ROOT_SETUP_TOKEN="):
                return line.split("=", 1)[1].strip()
        raise CheckFailed("there is no ROOT_SETUP_TOKEN in the env file")

    def exit_text(self):
        return self.early_exit


class Browser:
    """One HTTP client for both listeners. Paths under /v1/ go to the Agent listener, everything else to the operator listener. Never follows redirects.
    It keeps its own cookies. With auto_login it creates the admin account (first run) or signs in before its first operator request."""

    def __init__(self, root, auto_login=True):
        self.root = root
        self.cookies = {}
        self.auto_login = auto_login
        self.timeout = REQUEST_SECONDS

    def _needs_login(self, path):
        return self.auto_login and not self.cookies and not path.startswith(("/v1/", "/health", "/api/auth/"))

    def request(self, method, path, body=None, headers=None, raw=None, origin="default", cookies=True):
        if self._needs_login(path):
            self.sign_in()
        data = raw if raw is not None else (None if body is None else json.dumps(body).encode())
        sent = dict(headers or {})
        on_agent_listener = path.startswith("/v1/")
        port = self.root.agent_port if on_agent_listener else self.root.port
        if not on_agent_listener:
            sent.setdefault("Host", f"localhost:{self.root.port}")
        if origin == "default" and method != "GET":
            sent["Origin"] = self.root.base
        elif origin not in ("default", None):
            sent["Origin"] = origin
        if cookies and self.cookies and "Cookie" not in sent:
            sent["Cookie"] = "; ".join(f"{k}={v}" for k, v in self.cookies.items())
        if data is not None:
            sent.setdefault("Content-Type", "application/json")
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=self.timeout)
        connection.request(method, path, body=data, headers=sent)
        response = connection.getresponse()
        reply = Reply(response.status, response.getheaders(), response.read())
        connection.close()
        self._remember(reply)
        return reply

    def _remember(self, reply):
        for line in reply.cookies:
            name, _, rest = line.partition("=")
            if "Max-Age=0" in line:
                self.cookies.pop(name, None)
            else:
                self.cookies[name] = rest.split(";", 1)[0]

    def sign_in(self, username=ADMIN_USER, password=ADMIN_PASSWORD):
        """Creates the admin account if this Root has none yet, then signs in (setup signs in by itself)."""
        configured = self.request("GET", "/api/auth/status").body["configured"]
        if configured:
            reply = self.request("POST", "/api/auth/login", {"username": username, "password": password})
        else:
            reply = self.request("POST", "/api/auth/setup", {"username": username, "password": password, "confirm": password, "setup_token": self.root.setup_token()})
        expect(reply.status in (200, 201), f"sign-in gave {reply.status}: {reply.raw[:120]!r}")
        return reply

    def csrf(self):
        reply = self.request("GET", "/api/session")
        expect(reply.status == 200, f"/api/session gave {reply.status}")
        return reply.body["csrf_token"]

    def write(self, method, path, body=None, **kwargs):
        headers = dict(kwargs.pop("headers", {}))
        headers["X-CSRF-Token"] = self.csrf()
        return self.request(method, path, body, headers=headers, **kwargs)


_handed_out = set()


def _free_port():
    """A port nobody listens on, never one this test run was already given (the system may offer the same number twice, which made two listeners fight over it)."""
    while True:
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        if port not in _handed_out:
            _handed_out.add(port)
            return port


def _port_open(port):
    with socket.socket() as sock:
        sock.settimeout(0.2)
        return sock.connect_ex(("127.0.0.1", port)) == 0


def raw_exchange(root, payload, wait=3.0, listener="agent"):
    """Send raw bytes to a listener and return what comes back (or b'' if the server just closes)."""
    port = root.agent_port if listener == "agent" else root.port
    with socket.create_connection(("127.0.0.1", port), timeout=wait) as sock:
        sock.sendall(payload)
        chunks = []
        try:
            while True:
                chunk = sock.recv(65536)
                if not chunk:
                    break
                chunks.append(chunk)
        except (socket.timeout, ConnectionResetError):
            pass
        return b"".join(chunks)


@contextmanager
def running(**kwargs):
    root = RunningRoot(**kwargs).start()
    try:
        yield root
    finally:
        root.stop()


def enrolled_machine(browser, name="mini"):
    """Invite a machine, enroll it as an Agent would. Returns the machine token."""
    invite = browser.write("POST", "/api/enrollments", {"name": name})
    expect(invite.status == 201, f"invite gave {invite.status}: {invite.raw[:120]!r}")
    reply = Browser(browser.root).request("POST", "/v1/agents/enroll", {"enrollment_token": invite.body["enrollment_token"], "name": name}, origin=None)
    expect(reply.status == 200, f"enroll gave {reply.status}: {reply.raw[:120]!r}")
    return reply.body["machine_token"]


def good_heartbeat(**changes):
    body = {
        "facts": {"os": "linux", "arch": "aarch64", "cpu_cores": 20, "ram_total_mb": 131072, "disk_total_gb": 3800,
                  "free_ram_mb": 100000, "free_disk_gb": 3000, "gpu": [{"vendor": "nvidia", "model": "GB10", "memory_mb": 131072}],
                  "capabilities": {"vm": True, "container": True, "gpu_in_vm": False, "gpu_in_container": True}},
        "workloads": [{"id": "wl-1", "name": "demo", "kind": "container", "state": "running", "cpu": 2, "ram_mb": 2048,
                       "disk_gb": 20, "gpu_mode": "container", "address": None, "bundle_version": "1.0.0"}],
        "bundle_version": "1.0.0",
    }
    body.update(changes)
    return body


def local_private_ip():
    """This machine's private IPv4 address, or None (then the scan checks that need a real LAN are skipped)."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        try:
            sock.connect(("192.0.2.1", 9))
            ip = sock.getsockname()[0]
        except OSError:
            return None
    first, second = (int(part) for part in ip.split(".")[:2])
    private = first == 10 or (first == 172 and 16 <= second <= 31) or (first == 192 and second == 168)
    return ip if private else None
