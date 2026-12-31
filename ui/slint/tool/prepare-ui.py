"""Generate the Slint label bindings from the shared locale catalogs."""

import json
import sys
from pathlib import Path

base = Path(__file__).resolve().parents[1]
locales = base.parents[1] / "ui/src/i18n/locales"
keys = {
    "home": ("sidebar", "home"),
    "connections": ("sidebar", "connections"),
    "connection-previous-columns": ("connections", "previousColumns"),
    "connection-next-columns": ("connections", "nextColumns"),
    "routing": ("sidebar", "rules"),
    "logs": ("sidebar", "logs"),
    "settings": ("sidebar", "settings"),
    "mobile-nav-home": ("mobileNav", "home"),
    "mobile-nav-nodes": ("mobileNav", "nodes"),
    "mobile-nav-rules": ("mobileNav", "rules"),
    "mobile-nav-connections": ("mobileNav", "connections"),
    "mobile-nav-settings": ("mobileNav", "settings"),
    "default-option": ("common", "default"),
    "choose-option": ("mobileActions", "chooseOption"),
    "close": ("common", "close"),
    "edit-undo": ("native", "editUndo"),
    "edit-redo": ("native", "editRedo"),
    "edit-cut": ("native", "editCut"),
    "edit-copy": ("native", "editCopy"),
    "edit-paste": ("native", "editPaste"),
    "edit-select-all": ("native", "editSelectAll"),
    "edit-clear": ("logs", "clear"),
    "nav-nodes": ("sidebar", "server"),
    "nav-dns": ("sidebar", "dns"),
    "nav-profiles": ("rules", "networkProfile", "title"),
    "scene-name-placeholder": ("rules", "networkProfile", "namePh"),
    "scene-name-required": ("rules", "networkProfile", "errName"),
    "scene-wifi-hint": ("rules", "networkProfile", "ssidsHint"),
    "scene-wifi-placeholder": ("rules", "networkProfile", "ssidPh"),
    "scene-wifi-empty": ("mobileRules", "networkProfile", "listEmpty"),
    "scene-wifi-import": ("common", "bulkImport"),
    "scene-wifi-import-hint": ("rules", "networkProfile", "ssidBulkHint"),
    "scene-wifi-add": ("common", "add"),
    "scene-wifi-remove": ("common", "delete"),
    "nav-apps": ("sidebar", "appPolicy"),
    "nav-resources": ("sidebar", "ruleResources"),
    "nav-expand": ("sidebar", "expand"),
    "nav-collapse": ("sidebar", "collapse"),
    "nav-routing": ("sidebar", "group", "routing"),
    "nav-diagnostics": ("sidebar", "group", "diagnostics"),
    "pref-general": ("settings", "nav", "general"),
    "pref-mobile-general": ("settings", "general", "pageTitle"),
    "pref-startup-group": ("settings", "general", "groupStartup"),
    "pref-privacy-group": ("settings", "general", "groupPrivacy"),
    "pref-notifications-group": ("mobileSettings", "display", "notifyBlock"),
    "pref-network": ("settings", "nav", "network"),
    "pref-update": ("settings", "nav", "update"),
    "pref-backup": ("settings", "nav", "backup"),
    "pref-helper": ("settings", "nav", "helper"),
    "pref-app": ("settings", "nav", "back"),
    "pref-stack": ("settings", "nav", "groupNetStack"),
    "pref-system": ("settings", "nav", "groupSystem"),
    "exit-node": ("home", "exitNode"),
    "direct-exit": ("home", "routingDirect"),
    "blocked-exit": ("home", "routingBlock"),
    "loading": ("home", "fetchingStatus"),
    "home-exit-unconfirmed": ("mobileHome", "systemVpnExitUnknown"),
    "home-exit-ip": ("mobileHome", "exitIp"),
    "home-node-latency": ("mobileHome", "latencyLabel"),
    "home-network-check-help": ("mobileHome", "networkCheckHelp"),
    "home-not-checked": ("home", "unlockStatus", "idle"),
    "home-checking": ("home", "unlockStatus", "checking"),
    "home-session-total": ("mobileHome", "trafficSessionTotal"),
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
    "appearance-language-help": ("settings", "display", "languageDesc"),
    "appearance-language-help-mac": ("settings", "display", "languageDescMac"),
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
lines = [
    "// Generated from the Polaris locale catalogs. Use tool/prepare-ui.py to update.",
    "export struct Labels {",
    *(f"    {name}: string," for name in keys),
    "}",
    "export global LocalizedLabels {",
    "    out property <[Labels]> labels: [",
]
for lang in languages:
    j = json.loads((locales / f"{lang}.json").read_text())
    j["native"] = json.loads((locales / "auxiliary" / f"{lang}.json").read_text())["native"]
    def value(path):
        value = j
        for key in path:
            value = value[key]
        return value
    fields = {key: value(path) for key, path in keys.items()}
    # Keep every existing translated count position (e.g. Russian count at end).
    fields["pending-count-before"], fields["pending-count-after"] = fields["pending-count-before"].split("{{count}}")
    lines.append("        { " + ", ".join(f"{k}: {json.dumps(v, ensure_ascii=False)}" for k, v in fields.items()) + " },")
lines += ["    ];", "}"]

labels_file = base / "design-system/labels.slint"
result = "\n".join(lines) + "\n"
if "--check" in sys.argv:
    if labels_file.read_text() != result:
        raise SystemExit(f"Generated Slint labels drifted: {labels_file.name}")
else:
    labels_file.write_text(result)
