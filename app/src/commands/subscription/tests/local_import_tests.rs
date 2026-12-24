//! 原生本地导入沿用的解析器端到端产物验证（[`parse_local_import_owned`]）。
//!
//! 检查本地导入预览的 nodes、stats.failed 和 warnings，覆盖 MASQUE、Tailcat 以及证书固定信息。

use super::super::parse_local_import_owned;
use crate::i18n::Lang;
use serde_json::{json, Value};

#[cfg(desktop)]
#[tokio::test]
async fn dropped_native_import_reads_only_regular_files_within_the_picker_limit() {
    use super::super::{read_dropped_native_local_import, LOCAL_IMPORT_MAX_BYTES};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nodes.txt");
    assert_eq!(
        read_dropped_native_local_import(dir.path().to_owned()).await,
        Err("import.fileReadFail"),
    );
    std::fs::write(&path, "sample").unwrap();
    assert_eq!(
        read_dropped_native_local_import(path.clone())
            .await
            .unwrap()
            .as_deref(),
        Some("sample"),
    );
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(LOCAL_IMPORT_MAX_BYTES + 1)
        .unwrap();
    assert_eq!(
        read_dropped_native_local_import(path).await,
        Err("import.fileTooLarge"),
    );
}

const TC_PUB: &str = "lPLDHP0YorENQouqgSUx1GHu+3OcDc/F71Z3roMTSy4=";
const TC_DISCO: &str = "qQ+kiWwZ8BrTYDZpj+6bnx2JxWxx0SAh1krqPGndCmQ=";
const PIN_HEX: &str = "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881";

fn run(doc: &Value) -> Value {
    let resp = parse_local_import_owned(Lang::ZhCN, doc.to_string());
    assert!(resp.success, "本地导入失败：{:?}", resp.error);
    resp.data.expect("成功信封没有 data")
}

fn node<'a>(data: &'a Value, name: &str) -> &'a Value {
    data["nodes"]
        .as_array()
        .expect("nodes 不是数组")
        .iter()
        .find(|n| n["name"] == name)
        .unwrap_or_else(|| panic!("产物里没有节点 {name}：{}", data["nodes"]))
}

fn pin_warnings(data: &Value) -> Vec<String> {
    data["warnings"]
        .as_array()
        .expect("warnings 不是数组")
        .iter()
        .filter_map(Value::as_str)
        .filter(|w| w.contains("证书固定"))
        .map(str::to_owned)
        .collect()
}

fn doc() -> Value {
    json!({
        "endpoints": [
            { "type": "masque-client", "tag": "MQ", "server": "mq.example.com", "server_port": 443,
              "path": "/.well-known/masque/ip/" },
            // 生成侧会拒收（path 不以 / 开头）⇒ 计 failed，不入库。
            { "type": "masque-client", "tag": "MQ-BAD", "server": "mq.example.com", "server_port": 443,
              "path": "no-slash" }
        ],
        "outbounds": [
            { "type": "tailcat", "tag": "TC", "server_public_key": TC_PUB,
              "server_disco_key": TC_DISCO, "derp_region": 900 },
            { "type": "trojan", "tag": "TJ", "server": "t.example.com", "server_port": 443,
              "password": "p",
              "tls": { "enabled": true, "server_name": "t.example.com", "certificate_sha256": PIN_HEX } },
            { "type": "vless", "tag": "RL", "server": "r.example.com", "server_port": 443, "uuid": "u",
              "tls": { "enabled": true, "server_name": "sni", "certificate_sha256": PIN_HEX,
                       "reality": { "enabled": true, "public_key": "PBK", "short_id": "ab" } } }
        ]
    })
}

/// MASQUE / Tailcat 经本地导入命令产出对应节点；坏 MASQUE 计 failed。
#[test]
fn local_import_ipc_yields_masque_and_tailcat_nodes() {
    let data = run(&doc());
    assert_eq!(node(&data, "MQ")["protocol"], "masque-client");
    assert_eq!(node(&data, "TC")["protocol"], "tailcat");
    assert!(
        data["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|n| n["name"] != "MQ-BAD"),
        "生成侧会拒收的 MASQUE 节点进了预览"
    );
    assert_eq!(
        data["stats"]["failed"], 1,
        "坏 MASQUE 节点没计进 failed：{}",
        data["stats"]
    );
    assert_eq!(data["format"], "singbox");
}

/// 证书固定：会下发的 pin（trojan）计进提示并保留；reality 上内核不校验的 pin 不存、也不计数。
#[test]
fn local_import_ipc_warns_about_emitted_pins_and_drops_ignored_ones() {
    let data = run(&doc());
    let w = pin_warnings(&data);
    assert_eq!(w.len(), 1, "证书固定提示应恰好一条：{:?}", data["warnings"]);
    assert!(
        w[0].starts_with("1 个节点"),
        "计数口径应只含会下发的那一个：{}",
        w[0]
    );
    assert_eq!(
        node(&data, "TJ")["tlsSettings"]["certificateSha256"],
        PIN_HEX
    );
    assert!(
        node(&data, "RL")["tlsSettings"]
            .get("certificateSha256")
            .is_none(),
        "reality 节点的 pin 内核不校验，不该存：{}",
        node(&data, "RL")
    );
}

/// 反向对照：没有任何 pin 的同一批节点不出提示（证明上面那条不是恒出）。
#[test]
fn local_import_ipc_no_pin_no_warning() {
    let mut d = doc();
    for ob in d["outbounds"].as_array_mut().unwrap() {
        if let Some(tls) = ob.get_mut("tls").and_then(Value::as_object_mut) {
            tls.remove("certificate_sha256");
        }
    }
    let data = run(&d);
    assert!(pin_warnings(&data).is_empty(), "{:?}", data["warnings"]);
    assert_eq!(node(&data, "TC")["protocol"], "tailcat");
}

#[test]
fn local_import_ipc_preserves_the_empty_failure_and_exposes_only_the_safe_naive_reason() {
    let mut doc = json!({"outbounds":[
        {"type":"naive","tag":"fixture-tag","server":"peer.example","server_port":443,
            "password":"fixture-password","tls":{"enabled":true,"certificate_path":"fixture-path"}},
        {"type":"naive","server":"peer.example","server_port":443,
            "tls":{"enabled":true,"certificate_public_key_sha256":PIN_HEX}}
    ]});
    let rejected = doc.to_string();
    doc["outbounds"].as_array_mut().unwrap().push(json!({
        "type":"naive","tag":"ordinary","server":"peer.example","server_port":443
    }));
    for (lang, phrase) in [
        (Lang::ZhCN, "未导入"),
        (Lang::ZhTW, "未匯入"),
        (Lang::EnUS, "Skipped"),
        (Lang::Ru, "пропущены"),
        (Lang::Fa, "وارد نشدند"),
    ] {
        let response = parse_local_import_owned(lang, rejected.clone());
        assert!(!response.success);
        assert!(response.data.is_none());
        assert_eq!(
            response.code.as_deref(),
            Some("IMPORT_NAIVE_TRUST_UNSUPPORTED")
        );
        let error = response.error.unwrap();
        for field in [
            phrase,
            "tls.certificate_path",
            "tls.certificate_public_key_sha256",
        ] {
            assert!(error.contains(field), "{error}");
        }
        for value in [
            "fixture-path",
            "fixture-tag",
            "fixture-password",
            PIN_HEX,
            "{{detail}}",
        ] {
            assert!(!error.contains(value), "{error}");
        }

        let mixed = parse_local_import_owned(lang, doc.to_string())
            .data
            .unwrap();
        assert_eq!(node(&mixed, "ordinary")["protocol"], "naive");
        assert_eq!(
            mixed["stats"],
            json!({"imported":1,"unsupported":0,"skipped":0,"failed":2})
        );
        assert_eq!(mixed["warnings"], json!([error]));
    }

    let unknown = parse_local_import_owned(Lang::ZhCN, "not a configuration".to_owned());
    assert!(!unknown.success);
    assert!(unknown.code.is_none());
}

#[test]
fn local_import_snell_http_tls_all_formats_reach_the_owned_preview() {
    for (mode,base64) in [("http","c25lbGw6Ly9wYXJ0MSUzQXBhcnQyJTJCc2VjcmV0QHMuZXhhbXBsZTo0NDM/b2Jmcz1odHRwJm9iZnMtaG9zdD1Db3Zlci5FeGFtcGxlI1NO"),("tls","c25lbGw6Ly9wYXJ0MSUzQXBhcnQyJTJCc2VjcmV0QHMuZXhhbXBsZTo0NDM/b2Jmcz10bHMmb2Jmcy1ob3N0PUNvdmVyLkV4YW1wbGUjU04=")] {
        let uri=format!("snell://part1%3Apart2%2Bsecret@s.example:443?obfs={mode}&obfs-host=Cover.Example#SN");
        let native=json!({"outbounds":[{"type":"snell","tag":"SN","server":"s.example",
            "server_port":443,"version":4,"psk":"part1:part2+secret","obfs_mode":mode,"obfs_host":"Cover.Example"}]}).to_string();
        let clash=json!({"proxies":[{"name":"SN","type":"snell","server":"s.example","port":443,
            "version":4,"psk":"part1:part2+secret","obfs-opts":{"mode":mode,"host":"Cover.Example"}}]}).to_string();
        let yaml=format!("proxies:\n  - {{name: SN, type: snell, server: s.example, port: 443, version: 4, psk: 'part1:part2+secret', obfs-opts: {{mode: {mode}, host: Cover.Example}}}}\n");
        for text in [native,uri.clone(),format!("# list\n{uri}\n"),base64.to_owned(),clash,yaml] {
            let response=parse_local_import_owned(Lang::ZhCN, text);
            assert!(response.success,"{:?}",response.error);
            let data=response.data.unwrap();
            assert_eq!(data["stats"],json!({"imported":1,"unsupported":0,"skipped":0,"failed":0}));
            assert_eq!(data["subscriptions"],json!([]));
            let n=node(&data,"SN");
            assert_eq!(n["protocol"],"snell");
            assert_eq!(n["password"],"part1:part2+secret");
            assert_eq!(n["snellSettings"]["version"],4);
            assert_eq!(n["snellSettings"]["obfsMode"],mode);
            assert_eq!(n["snellSettings"]["obfsHost"],"Cover.Example");
            assert!(n.get("subscriptionId").is_none());
            assert!(n.get("tlsSettings").is_none());
        }
    }
}

#[test]
fn local_import_snell_mixed_bad_nodes_keep_exact_failure_counts_and_size_bound() {
    let native = json!({"outbounds":[
        {"type":"snell","tag":"SN","server":"s.example","server_port":443,"version":4,"psk":"pw","obfs_mode":"tls"},
        {"type":"snell","tag":"bad","server":"s.example","server_port":443,"version":4,"psk":"pw","obfs_mode":"unknown"}
    ]});
    let data = run(&native);
    assert_eq!(
        data["stats"],
        json!({"imported":1,"unsupported":0,"skipped":0,"failed":1})
    );
    assert_eq!(node(&data, "SN")["snellSettings"]["obfsMode"], "tls");
    assert!(node(&data, "SN")["snellSettings"].get("obfsHost").is_none());
    let response = parse_local_import_owned(
        Lang::ZhCN,
        "snell://pw@s.example:443?obfs=tls#SN\nsnell://pw@s.example:443?version=6&obfs=tls#bad"
            .into(),
    );
    assert!(response.success);
    assert_eq!(
        response.data.unwrap()["stats"],
        json!({"imported":1,"unsupported":0,"skipped":0,"failed":1})
    );
    let clash = json!({"proxies":[
        {"name":"SN","type":"snell","server":"s.example","port":443,"version":4,"psk":"pw","obfs-opts":{"mode":"tls","host":""}},
        {"name":"bad","type":"snell","server":"s.example","port":443,"version":4,"psk":"pw","obfs-opts":{"mode":true}}
    ]});
    let data = run(&clash);
    assert_eq!(
        data["stats"],
        json!({"imported":1,"unsupported":0,"skipped":1,"failed":0})
    );
    assert!(node(&data, "SN")["snellSettings"].get("obfsHost").is_none());
    let oversized = parse_local_import_owned(Lang::ZhCN, "x".repeat(10 * 1024 * 1024 + 1));
    assert!(!oversized.success);
    assert!(oversized.error.unwrap().contains("内容过大"));
}
