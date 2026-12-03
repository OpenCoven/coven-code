#!/usr/bin/env python3
"""Exercise account listings and routed turns through one frozen engine binary."""
import hashlib
import http.server
import json
import os
from pathlib import Path
import shlex
import shutil
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import uuid

from fake_anthropic import Handler, sse, text_turn


def account(root):
    return (root / "account").read_text().strip()


def selector(root):
    return f"gpt-fixture-{account(root)}"


def label(root):
    return f"Fixture {account(root).upper()} model"


def emit(**event):
    print(json.dumps(event), flush=True)


def fixture(runtime, args):
    root = Path(os.environ["CATALOG_FIXTURE"])
    model = selector(root)
    signed_in = account(root) != "offline"
    if runtime == "claude" and args == ["auth", "status", "--json"]:
        emit(loggedIn=signed_in, authMethod="claude.ai")
        return
    if runtime == "agy" and args == ["models"]:
        if not signed_in:
            sys.exit("authentication required")
        print(f"{model}  {label(root)}")
        return
    request = json.loads(sys.stdin.readline())
    if request.get("type") == "control_request":
        assert runtime == "claude" and request["request"]["subtype"] == "initialize"
        emit(type="control_response", response={
            "request_id": request["request_id"], "subtype": "success",
            "response": {"models": [{"value": model, "displayName": label(root)}]},
        })
        return
    model = args[args.index("--model") + 1]
    answer = f"answered-{runtime}-{model}"
    if runtime == "agy":
        assert request["event"] == "user"
        emit(event="init", conversation_id="fixture-agy", init={"model": model})
        emit(event="result", result={"status": "SUCCESS", "response": answer})
    else:
        assert request["type"] == "user"
        emit(type="system", subtype="init", session_id="fixture-claude", model=model)
        emit(type="assistant", message={"model": model, "content": [{"type": "text", "text": answer}]})
        emit(type="result", subtype="success", is_error=False, usage={"input_tokens": 1, "output_tokens": 1})


class ModelsHandler(Handler):
    def do_CONNECT(self):
        # Serve one fixed origin entirely in process. No upstream connection.
        if self.path != "chatgpt.com:443" or not hasattr(self.server, "fixture_tls"):
            self.send_error(403)
            return
        self.send_response(200)
        self.end_headers()
        self.wfile.flush()
        self.close_connection = True
        with self.server.fixture_tls.wrap_socket(self.connection, server_side=True) as secure:
            ModelsHandler(secure, self.client_address, self.server)

    def codex_account(self):
        profile = self.headers.get("ChatGPT-Account-Id")
        if profile not in ("one", "two") or self.headers.get("Authorization") != f"Bearer fixture-{profile}":
            self.send_error(403)
            return None
        return profile

    def do_GET(self):
        root = self.server.fixture_root
        if self.path.startswith("/backend-api/codex/models?"):
            profile = self.codex_account()
            if not profile:
                return
            if account(root) == "offline":
                self.send_error(503)
                return
            data = {"models": [{"slug": f"gpt-fixture-{profile}", "display_name": f"Fixture {profile.upper()} model",
                                "visibility": "list", "priority": 1}]}
        elif self.path.startswith("/v1/models?"):
            if account(root) != "offline" and self.headers.get("x-api-key") != f"fixture-{account(root)}":
                self.send_error(403)
                return
            if account(root) == "offline":
                self.send_error(503)
                return
            if "after_id=first-page" not in self.path:
                data = {"data": [{"id": "first-page", "display_name": "Page one"}],
                        "has_more": True, "last_id": "first-page"}
            else:
                data = {"data": [{"id": selector(root), "display_name": label(root)}], "has_more": False}
        elif self.path == "/public-catalog":
            data = {"anthropic": {"id": "anthropic", "name": "Anthropic", "models": {
                "public-fixture": {"id": "public-fixture", "name": "Public fixture"}
            }}}
        else:
            self.send_error(404)
            return
        self.respond(200, "application/json", json.dumps(data).encode())

    def reply_to(self, request):
        model = request["model"]
        if self.path == "/backend-api/codex/responses":
            if not self.codex_account():
                return
            body = (
                sse("response.created", {"response": {"id": "fixture", "model": model}})
                + sse("response.output_text.delta", {"output_index": 0, "delta": f"answered-codex-{model}"})
                + sse("response.completed", {"response": {"id": "fixture", "model": model}})
            )
        elif self.path.startswith("/v1/messages"):
            if self.headers.get("x-api-key") != "fixture-two":
                self.send_error(403)
                return
            body = text_turn(f"answered-http-{model}")
        else:
            self.send_error(404)
            return
        self.respond(200, "text/event-stream", body)


def codex_fixture(root, config_dir, client_env, server):
    # On Linux, native-tls/OpenSSL honors process-local CA files. macOS
    # Security.framework uses keychain trust, so that case runs in Linux CI.
    cert = root / "fixture.crt"
    key = root / "fixture.key"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                    "-keyout", key, "-out", cert, "-days", "1", "-subj", "/CN=chatgpt.com",
                    "-addext", "subjectAltName=DNS:chatgpt.com"], check=True, capture_output=True)
    server.fixture_tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    server.fixture_tls.load_cert_chain(cert, key)
    cert_dir = root / "certs"
    cert_dir.mkdir()
    client_env.update(SSL_CERT_FILE=str(cert), SSL_CERT_DIR=str(cert_dir),
                      HTTPS_PROXY=f"http://127.0.0.1:{server.server_port}")
    accounts = {"active": "one", "profiles": {}}
    for profile in ("one", "two"):
        accounts["profiles"][profile] = {"id": profile}
        folder = config_dir / "accounts" / "codex" / profile
        folder.mkdir(parents=True)
        (folder / "codex_tokens.json").write_text(json.dumps({
            "access_token": f"fixture-{profile}", "account_id": profile,
        }))
    (config_dir / "accounts.json").write_text(json.dumps({"providers": {"codex": accounts}}))


def wait_for(check, description):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        if check():
            return
        time.sleep(0.15)
    raise AssertionError(description)


def run_case(binary, root, runtime, ui, server):
    server_url = f"http://127.0.0.1:{server.server_port}"
    home = root / "home"
    settings = home / ".coven-code" / "settings.json"
    settings.parent.mkdir(parents=True)
    settings.write_text('{"hasCompletedOnboarding":true}')
    project = root / "project"
    project.mkdir()
    provider = "antigravity" if runtime == "agy" else "anthropic"
    client_env = {
        "PATH": os.defpath, "HOME": str(home), "TERM": "xterm-256color",
        "USER": "fixture", "LANG": "en_US.UTF-8", "CATALOG_FIXTURE": str(root),
        "COVEN_CODE_UI": ui, "COVEN_CODE_DISABLE_UPDATE_CHECK": "1",
        "COVEN_CODE_MODELS_URL": server_url + "/public-catalog",
        "HTTP_PROXY": "http://127.0.0.1:1", "HTTPS_PROXY": "http://127.0.0.1:1",
        "NO_PROXY": "127.0.0.1",
    }
    for child, env_name in [("claude", "COVEN_CODE_CLAUDE_BIN"), ("agy", "COVEN_CODE_AGY_BIN")]:
        path = root / child
        path.write_text("#!/bin/sh\nexec " + shlex.join([
            sys.executable, "-B", str(Path(__file__).resolve()), "--fixture", child
        ]) + ' "$@"\n')
        path.chmod(0o700)
        client_env[env_name] = str(path)
    if runtime == "http":
        client_env.update(ANTHROPIC_API_KEY="fixture-one", ANTHROPIC_BASE_URL=server_url)

    def cli(*args):
        result = subprocess.run([binary, *args], env=client_env, cwd=project,
                                timeout=35, text=True, capture_output=True)
        if result.returncode:
            raise AssertionError(f"{runtime}/{ui}: {args!r} exited {result.returncode}: {result.stderr}")
        return result.stdout

    def models(*flags):
        return json.loads(cli("models", provider, "--json", *flags))

    if runtime == "codex":
        provider = "codex"
        codex_fixture(root, settings.parent, client_env, server)
    (root / "account").write_text("one")
    key_one = f"{provider}/{selector(root)}"
    assert models()[key_one]["availability"] == "account"
    (root / "account").write_text("two")
    selected = selector(root)
    key_two = f"{provider}/{selected}"
    if runtime == "codex":
        cli("codex", "switch", "two")
    elif runtime == "http":
        client_env["ANTHROPIC_API_KEY"] = "fixture-two"
    updated = models("--refresh")
    assert key_one not in updated and updated[key_two]["availability"] == "account"

    socket = "coven-catalog-" + uuid.uuid4().hex
    tmux_cmd = [shutil.which("tmux"), "-L", socket, "-f", "/dev/null"]

    def tmux(*args):
        return subprocess.check_output([*tmux_cmd, *args], text=True, timeout=10)

    def pane():
        return tmux("capture-pane", "-p", "-t", "catalog")

    def shown(needle):
        try:
            wait_for(lambda: needle in pane(), f"expected {needle!r}")
        except AssertionError as err:
            raise AssertionError(f"{runtime}/{ui}: {err}\n{pane()}") from err

    def keys(*args):
        tmux("send-keys", "-t", "catalog", *args)

    def submit(text):
        keys("-l", "--", text)
        keys("Enter")

    launch_args = ["--provider", provider]
    if runtime == "agy":
        # Start as a new user with only agy installed, then use the numbered
        # setup choice. The child continues to own its signed-in account.
        settings.write_text('{"hasCompletedOnboarding":false}')
        client_env.pop("COVEN_CODE_CLAUDE_BIN")
        launch_args = []
    command = shlex.join(["env", "-i", *(f"{k}={v}" for k, v in client_env.items()),
                          binary, *launch_args])
    tmux("new-session", "-d", "-s", "catalog", "-c", str(project),
         "-x", os.environ.get("TUI_WIDTH", "120"), "-y", os.environ.get("TUI_HEIGHT", "40"), command)
    try:
        if runtime == "agy":
            shown("Google Antigravity")
            keys("3")
        else:
            shown("preview" if ui == "next" else "Coven v")
            submit("/model")
        shown(label(root))
        keys("-l", "--", selected)
        keys("Enter")
        answer = f"answered-{runtime}-{selected}"
        submit("Reply with the test marker.")
        shown(answer)
        if runtime == "agy":
            assert answer in cli("--print", "Check the picker selection after restart.")
            (root / "account").write_text("offline")
            submit("/model agy/unlisted-explicit")
            wait_for(lambda: json.loads(settings.read_text()).get("config", {}).get("model")
                     == "antigravity/unlisted-explicit", "typed model selection was not persisted")
            answer = "answered-agy-unlisted-explicit"
    finally:
        subprocess.run([*tmux_cmd, "kill-server"], capture_output=True)
    # A newly started engine must dispatch the persisted selection, even after
    # the account list fails and the public metadata has never seen this ID.
    (root / "account").write_text("offline")
    assert key_two not in models()
    assert answer in cli("--print", "Reply with the saved model marker.")
    if runtime == "agy":
        restricted = subprocess.run([binary, "--hosted-review", "--print", "Restricted turn"],
                                    env=client_env, cwd=project, text=True, capture_output=True, timeout=30)
        assert restricted.returncode != 0, "Hosted review unexpectedly completed a delegated turn"
        assert "Antigravity CLI cannot run in hosted review" in restricted.stderr + restricted.stdout
    print(f"PASS {runtime}/{ui}: account switch, picker selection, turn, failed listing and restart", flush=True)


def main(binary):
    runtimes = ["http", "claude", "agy"]
    if sys.platform.startswith("linux"):
        runtimes.append("codex")
    else:
        print("SKIP Codex TLS fixture requires Linux process-local CA trust", flush=True)
    for runtime in runtimes:
        for ui in ("classic", "next"):
            with tempfile.TemporaryDirectory(prefix="coven-models-") as scratch:
                root = Path(scratch)
                with http.server.ThreadingHTTPServer(("127.0.0.1", 0), ModelsHandler) as server:
                    server.fixture_root = root
                    thread = threading.Thread(target=server.serve_forever, daemon=True)
                    thread.start()
                    try:
                        run_case(binary, root, runtime, ui, server)
                    finally:
                        server.shutdown()
                        thread.join()


if __name__ == "__main__":
    if sys.argv[1] == "--fixture":
        fixture(sys.argv[2], sys.argv[3:])
    else:
        with tempfile.TemporaryDirectory(prefix="coven-catalog-binary-") as directory:
            binary = Path(directory) / "coven-code"
            shutil.copy2(Path(sys.argv[1]).resolve(strict=True), binary)
            digest = hashlib.sha256()
            with binary.open("rb") as executable:
                for block in iter(lambda: executable.read(1024 * 1024), b""):
                    digest.update(block)
            print(f"Frozen engine SHA-256 {digest.hexdigest()}", flush=True)
            main(str(binary))
