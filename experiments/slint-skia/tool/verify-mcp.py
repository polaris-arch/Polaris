"""Exercise only the synthetic debug fixture via Slint's localhost MCP."""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import socket
import subprocess
import time
import urllib.error
import urllib.request


def check(binary, out, requested_port=0):
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
        listener.bind(("127.0.0.1", requested_port))
        port = listener.getsockname()[1]

    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *_args, **_kwargs):
            return None

    client = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
    endpoint = f"http://127.0.0.1:{port}/mcp"
    next_id = 0

    def rpc(method, params):
        nonlocal next_id
        next_id += 1
        call = dict(jsonrpc="2.0", id=next_id, method=method, params=params)
        request = urllib.request.Request(
            endpoint,
            data=json.dumps(call).encode(),
            headers={"Content-Type": "application/json", "Accept": "application/json"},
        )
        with client.open(request, timeout=3) as response:
            received = json.load(response)
        if received.get("id") != next_id or "error" in received:
            raise RuntimeError(f"Bad MCP reply for {method}")
        return received["result"]

    def call(name, **arguments):
        result = rpc("tools/call", dict(name=name, arguments=arguments))
        if result.get("isError"):
            raise RuntimeError(f"{name}: {result['content'][0]['text']}")
        return result["content"]

    def data(name, **arguments):
        return json.loads(call(name, **arguments)[0]["text"])

    def picture(label, window):
        block = next(x for x in call("take_screenshot", windowHandle=window) if x["type"] == "image")
        png = base64.b64decode(block["data"], validate=True)
        if block.get("mimeType") != "image/png" or not png.startswith(b"\x89PNG\r\n\x1a\n"):
            raise RuntimeError("Invalid screenshot")
        (out / f"{label}.png").write_bytes(png)
        return hashlib.sha256(png).hexdigest()

    env = dict(os.environ, SLINT_MCP_HOST="127.0.0.1", SLINT_MCP_PORT=str(port),
               SLINT_BACKEND="headless-software")
    with (out / "mcp-process.log").open("wb") as log:
        child = subprocess.Popen([str(binary)], env=env, stdout=log, stderr=log)
        try:
            for _ in range(40):
                if child.poll() is not None:
                    raise RuntimeError(f"Fixture exited; see {log.name}")
                try:
                    rpc("initialize", {"protocolVersion": "2024-11-05", "capabilities": {},
                                       "clientInfo": {"name": "polaris-headless", "version": "1"}})
                    windows = data("list_windows").get("windowHandles", [])
                    if windows:
                        break
                except urllib.error.URLError as exc:
                    if not isinstance(exc.reason, ConnectionRefusedError):
                        raise
                time.sleep(0.15)
            else:
                raise RuntimeError(f"No MCP window registered; see {log.name}")
            if len(windows) != 1:
                raise RuntimeError(f"Expected exactly one isolated fixture, got {len(windows)}")
            window = windows[0]
            root = data("get_window_properties", windowHandle=window)["rootElementHandle"]

            def tree(label):
                result = data("get_element_tree", elementHandle=root, maxElements=400)
                if result.get("debugInfoMissing") or result.get("truncated"):
                    raise RuntimeError("Incomplete fixture element tree")
                (out / f"{label}.json").write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n")
                return result["elements"]

            before = tree("before")
            matching = [e for e in before if e.get("accessibleLabel") == "Apply Now" and e.get("accessibleRole") == "Button"]
            if len(matching) != 1:
                raise RuntimeError(f"Apply in initial tree: {len(matching)}")
            before_png = picture("before", window)
            call("click_element", elementHandle=matching[0]["handle"])
            after = tree("after")
            if any(e.get("accessibleLabel") in {"Apply Now", "Reset"} for e in after):
                raise RuntimeError("Click did not dismiss the synthetic pending row")
            after_png = picture("after", window)
            if before_png == after_png:
                raise RuntimeError("Before and after PNGs must differ")
            receipt = dict(mode="local_debug_mcp_synthetic_only", renderer="headless-software",
                           beforeNodes=len(before), afterNodes=len(after),
                           beforeSha256=before_png, afterSha256=after_png, interaction="apply-dismiss")
            (out / "mcp-receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
            print("MCP fixture: screenshot, element tree and pointer transition passed.")
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--port", type=int, default=0, help="Use a specific configured loopback port")
    args = parser.parse_args()
    if args.port and not 1024 <= args.port <= 65535:
        parser.error("--port must be unprivileged (1024–65535) or ephemeral (0)")
    args.output.mkdir(exist_ok=True, parents=True)
    check(args.binary.resolve(strict=True), args.output.resolve(), args.port)
