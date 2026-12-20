# GeoIP & GeoSite data files

[简体中文](geo-rulesets.md) · **English**

Polaris ships initial sing-box routing rule sets (`.srs`) so startup does not depend on a download. The app copies them to `<userData>/rules/`. Update them under Rule Resources.

The authoritative list lives in `crates/config-engine/src/user_config/builtin_geo_rulesets.rs` (`builtin_geo_rulesets()`); the count is pinned by `src-tauri/build.rs::EXPECTED_SRS_COUNT` together with `scripts/verify-packaging.mjs inventory`. Current set — **28 files (7 geoip + 21 geosite)**:

- **China baseline (3)** — `geoip-cn` · `geosite-cn` · `geosite-geolocation-!cn`. Source: SagerNet [sing-geoip](https://github.com/SagerNet/sing-geoip) / [sing-geosite](https://github.com/SagerNet/sing-geosite) (rule-set branch).
- **App-routing presets** — `geosite-*` for popular apps (youtube, netflix, tiktok, telegram, twitter, instagram, openai, anthropic, category-ai-!cn, google, github, spotify, steam, epicgames, riot, disney) plus `geoip-*` for a few (netflix, telegram, twitter). Source: [MetaCubeX/meta-rules-dat](https://github.com/MetaCubeX/meta-rules-dat) (`@sing`).
- **Region splitting (Iran / Russia)** — `geosite-category-ir` · `geosite-category-ru` · `geoip-ir` · `geoip-ru`. Source: MetaCubeX/meta-rules-dat.
- **Private / LAN** — `geoip-private` · `geosite-private` (local/intranet direct).

The bundled rule sets are in `resources/data/`. This document is not part of the installer. The core, Cronet, and dashboard are fetched at build time; see [Build and Package](build-and-package.en.md).

## Usage

- **Smart-split mode**: CN IPs/domains go direct, the rest through the proxy.
- **App routing**: per-app proxy / direct / block, backed by the app-routing geo sets.
- **Region splitting**: domestic-direct / reverse "back-home" using the region geo sets.
- **Custom rules**: reference any tag via `res:builtin:<tag>` or `rule_set` in a route rule.

## Updating

Built-in sets refresh in-app (Rule Resources → update; auto-update is on by default).

SagerNet publishes `.srs` files on the `rule-set` branch. The `.db` release assets cannot be used as `.srs` rule-sets. To refresh a single file manually from the official source, e.g.:

```bash
curl -fL -o geoip-cn.srs https://raw.githubusercontent.com/SagerNet/sing-geoip/rule-set/geoip-cn.srs
```

## Using a rule-set in a sing-box config

```json
{
  "route": {
    "rule_set": [
      { "tag": "geoip-cn", "type": "local", "format": "binary", "path": "/path/to/geoip-cn.srs" },
      { "tag": "geosite-cn", "type": "local", "format": "binary", "path": "/path/to/geosite-cn.srs" }
    ],
    "rules": [
      { "rule_set": ["geoip-cn", "geosite-cn"], "outbound": "direct" }
    ]
  }
}
```
