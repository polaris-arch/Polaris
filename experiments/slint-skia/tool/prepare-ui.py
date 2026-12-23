"""Keep native Slint tokens aligned with the approved Polaris visual and locale contract."""
from pathlib import Path
import colorsys, json, re, sys

base = Path(__file__).resolve().parents[1]
root = base.parents[1]
tokens_file = root / "ui/src/styles/tokens.resolved.css"
locales = root / "ui/src/i18n/locales"
source = tokens_file.read_text()
source = re.sub(r"/\*[\s\S]*?\*/", "", source)
light, dark = re.findall(r":root[^{}]*\{([^{}]*)\}", source)[:2]
parse = lambda block: dict(re.findall(r"--([\w-]+):\s*([^;]+);", block))
light = parse(light)
dark = {**light, **parse(dark)}
palette = ("bg", "surface", "surface-2", "line", "fg", "fg-dim", "flow", "flow-weak", "ok", "warn", "warn-weak", "dn", "up", "aurora", "fg-faint", "hair")
def rgb(value):
    h, s, l = (float(x.rstrip("%")) for x in value.split())
    return "#" + "".join(f"{round(255 * c):02x}" for c in colorsys.hls_to_rgb(h / 360, l / 100, s / 100))
keys = {
    "home": ("sidebar", "home"),
    "connections": ("sidebar", "connections"),
    "routing": ("sidebar", "rules"),
    "logs": ("sidebar", "logs"),
    "settings": ("sidebar", "settings"),
    "exit-node": ("home", "exitNode"),
    "direct-exit": ("home", "directConnection"),
    "saved-direct-exit": ("home", "routingDirect"),
    "blocked-exit": ("home", "routingBlock"),
    "flow": ("home", "connectionFlow"),
    "loading": ("home", "fetchingStatus"),
    "traffic-no-samples": ("mobileHome", "noSamples"),
    "traffic-chart": ("mobileHome", "trafficChart"),
    "traffic-window": ("mobileHome", "trafficWindow"),
    "traffic-download": ("mobileHome", "trafficDownload"),
    "traffic-upload": ("mobileHome", "trafficUpload"),
    "unavailable": ("home", "statusProxyUnavailable"),
    "helper-registration": ("helper", "actionError", "registrationFailedCompact"),
    "stopped": ("home", "statusDisconnected"),
    "starting": ("home", "statusStarting"),
    "running": ("home", "statusConnected"),
    "waiting-for-network": ("home", "statusWaitingForNetwork"),
    "pending": ("home", "pendingBarTitle"),
    "pending-count-before": ("home", "pendingBarTitle"),
    "pending-count-after": ("home", "pendingBarTitle"),
    "pending-config": ("home", "pendingBarConfigOnly"),
    "pending-native": ("home", "pendingNativeCleanupUnknown"),
    "pending-unconfirmed": ("home", "pendingConfigDetailsUnavailable"),
    "reset": ("home", "pendingResetBtn"),
    "apply": ("home", "pendingApplyBtn"),
    "display": ("settings", "nav", "display"),
    "appearance": ("settings", "nav", "appearance"),
    "appearance-language": ("settings", "appearance", "language"),
    "appearance-theme": ("settings", "appearance", "theme"),
    "appearance-system": ("settings", "appearance", "system"),
    "appearance-light": ("settings", "appearance", "light"),
    "appearance-dark": ("settings", "appearance", "dark"),
    "about": ("settings", "nav", "about"),
    "about-tagline": ("settings", "about", "tagline"),
    "about-core": ("settings", "update", "coreCard"),
    "about-core-bundled": ("settings", "update", "coreBundled"),
}
languages = ("zh-CN", "en-US", "zh-TW", "ru", "fa")
lines = ["// Generated from Polaris token and locale sources. Do not edit.", "export struct Labels {"]
lines += [f"    {name}: string," for name in keys]
lines += ["}", "export struct Palette {"]
lines += [f"    {k}: color," for k in palette]
lines += ["}", "export global SharedDesign {"]
for name, values in [("light", light), ("dark", dark)]:
    fields = ", ".join(f"{k}: {rgb(values[k])}" for k in palette)
    lines += [f"    out property <Palette> {name}: {{ {fields} }};"]
lines += [f"    out property <length> {k}: {light[k]};" for k in ("r", "r-sm", "r-lg", "sp-2", "sp-3", "sp-4", "sp-6")]
lines += ["    out property <[Labels]> labels: ["]
for lang in languages:
    j = json.loads((locales / f"{lang}.json").read_text())
    def value(path):
        value = j
        for key in path:
            value = value[key]
        return value
    fields = {key: value(path) for key, path in keys.items()}
    # Keep every existing translated count position (e.g. Russian count at end).
    fields["pending-count-before"], fields["pending-count-after"] = fields["pending"].split("{{count}}")
    fields["pending"] = fields["pending"].replace("{{count}}", "1")
    lines.append("        { " + ", ".join(f"{k}: {json.dumps(v, ensure_ascii=False)}" for k, v in fields.items()) + " },")
lines += ["    ];", "}"]
def update(dest, result):
    if "--check" in sys.argv:
        if dest.read_text() != result:
            raise SystemExit(f"Generated Slint resources drifted: {dest.name}")
    else:
        dest.write_text(result)

update(base / "design-system/tokens.slint", "\n".join(lines) + "\n")
for sample, (w, h) in {"light": (1060, 630), "dark-fa": (448, 515)}.items():
    fixture = json.loads((base / "fixtures" / f"dashboard-{sample}.json").read_text())
    bindings = "".join(
        f"    {key}: {json.dumps(value, ensure_ascii=False)};\n"
        for key, value in fixture.items()
        if (key, value) != ("language", 0)
    )
    capture = (
        '// Generated from fixtures: sample data, not live.\n'
        'import { Dashboard } from "dashboard.slint";\n'
        'export component Capture inherits Dashboard {\n'
        f"    width: {w}px;\n    height: {h}px;\n" + bindings + "}\n"
    )
    update(base / "ui" / f"capture-{sample}.slint", capture)
