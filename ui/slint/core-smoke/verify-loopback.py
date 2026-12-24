"""Run only the App dev's verified Linux Core, in a temporary loopback fixture."""
import hashlib, json, os, pathlib, secrets, socket, subprocess, sys, tempfile

if sys.platform != "linux" or os.geteuid() == 0 or len(sys.argv) != 3:
    raise SystemExit("requires unprivileged Linux: verify-loopback.py CORE SMOKE")
base = pathlib.Path(__file__).resolve().parents[3]
core = pathlib.Path(sys.argv[1]).resolve(strict=True)
check_only = sys.argv[2] == "--check-config"
smoke = None if check_only else pathlib.Path(sys.argv[2]).resolve(strict=True)
contract = json.loads((base / "scripts/desktop-core/release-contract.json").read_text())
assets = contract["platforms"]["linux"]["archive"]["members"]
def check(path, name):
    expected, = [digest for member, digest in assets.items() if member.endswith("/" + name)]
    if hashlib.sha256(path.read_bytes()).hexdigest() != expected:
        raise SystemExit("fixture rejected: mismatch to App dev's Core contract")
check(core, "sing-box")
check(core.parent / "libcronet.so", "libcronet.so")

def os_start(pid):
    row = pathlib.Path(f"/proc/{pid}/stat").read_text().rsplit(")",1)[1].split()
    return int(row[19])

with tempfile.TemporaryDirectory(prefix="polaris-slint-loopback-") as scratch:
    s1, s2 = socket.socket(), socket.socket()
    for s in (s1, s2): s.bind(("127.0.0.1", 0))
    api, mixed = [s.getsockname()[1] for s in (s1,s2)]
    secret = secrets.token_hex(16)
    config = {
        "log": {"level": "warn"},
        "inbounds": [{"type": "mixed", "tag": "local", "listen": "127.0.0.1", "listen_port": mixed}],
        "outbounds": [{"type": "direct", "tag": "direct"}],
        "route": {"rules": [{"ip_cidr": "127.0.0.1/32", "outbound": "direct"}, {"action":"reject"}], "final": "direct"},
        "services": [{"type": "api", "listen": "127.0.0.1", "listen_port": api, "secret": secret}],
    }
    config_path = pathlib.Path(scratch)/"config.json"
    fd=os.open(config_path,os.O_WRONLY|os.O_CREAT|os.O_EXCL,0o600)
    with os.fdopen(fd,"w") as file: json.dump(config,file)
    env={"PATH":"/usr/bin:/bin","HOME":scratch,"LD_LIBRARY_PATH":str(core.parent)}
    subprocess.run([core,"check","-c",config_path],env=env,cwd=scratch,check=True,timeout=8)
    s1.close();s2.close()
    if check_only:
        print("verified Core accepted loopback-only configuration; no process started")
        raise SystemExit(0)
    with subprocess.Popen([core,"run","-c",config_path],env=env,cwd=scratch) as process:
        try:
            original = os_start(process.pid)
            subprocess.run([smoke,str(api),str(mixed)],cwd=scratch,
                env={**env,"POLARIS_SLINT_FIXTURE_SECRET":secret}, check=True,timeout=45)
            assert process.poll() is None and os_start(process.pid) == original
            print("Linux OS start identity remained unchanged; same child PID")
        finally:
            if process.poll() is None: process.terminate()
            try: process.wait(timeout=4)
            except subprocess.TimeoutExpired: process.kill();process.wait(timeout=4)
