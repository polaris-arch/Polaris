//! 报告随包核的配置 schema 变化，不以全量快照差异阻塞发布。
//!
//! Polaris 只建模 Core 配置的一部分。快照记录根对象和 `$defs` 的属性路径及 enum/const
//! 取值，不代表该构建实际收不收。App 生成的配置由 `kernel_accepts_full_config` 和
//! `kernel_accepts_outbounds` 使用 Core 验证。
//!
//! 查看差异：`cargo test -p polaris-config-engine --test core_schema_surface -- --show-output`。
//! 审查后可使用 `POLARIS_REGEN_SCHEMA_SURFACE=1` 重跑测试，更新快照。

use std::path::Path;

#[path = "support/core_locator.rs"]
mod core_locator;

use core_locator::{command_for_core, core_or_skip, repo_root};

/// 夹具：`sing-box schema` 输出里 `<$defs 名>.<属性名>` 的排序去重清单。
const FIXTURE: &str = "tests/fixtures/core-schema-surface.txt";

/// 根对象自己的属性挂在这个作用域名下（`$defs` 里没有「根」这个条目）。
///
/// 尖括号取自 JSON Schema 不可能出现的字面量 ⇒ 与任何 `$defs` 名都不会撞；排序上恒在最前，
/// 夹具 diff 里根那一段永远聚在一起。
const ROOT_SCOPE: &str = "<root>";

/// 一个属性自身的**取值域**：`enum` 的全部取值 + `const` 的单值，按 JSON 字面量排序去重。
///
/// 沿 `anyOf` / `oneOf` / `allOf` / `items` 下钻（同一个字段常写成「标量或标量数组」两副面孔，
/// 取值域挂在里层），但**不进 `properties`** —— 那是下一级字段的事，粒度与本门的路径一致。
///
/// 用 JSON 字面量而不是裸值渲染：上游确有 `enum: ["default", ""]` 这种含空串的取值域，
/// 裸拼会把它变成一个看不见的差异。
fn collect_domain(node: &serde_json::Value, out: &mut std::collections::BTreeSet<String>) {
    match node {
        serde_json::Value::Array(items) => {
            for v in items {
                collect_domain(v, out);
            }
        }
        serde_json::Value::Object(map) => {
            if let Some(serde_json::Value::Array(vals)) = map.get("enum") {
                out.extend(vals.iter().map(|v| v.to_string()));
            }
            if let Some(c) = map.get("const") {
                out.insert(c.to_string());
            }
            for (k, v) in map {
                if k != "properties" && k != "enum" && k != "const" {
                    collect_domain(v, out);
                }
            }
        }
        _ => {}
    }
}

/// 递归收集一个 `$defs` 条目下所有 `properties` 的键，**按协议分支分域**，并给每个属性附上取值域。
///
/// 三处不能省：
///
/// 1. **通用递归**而不是只看顶层 `properties`：上游用 `oneOf` / `allOf` 表达协议分支，
///    只看顶层会漏掉绝大部分协议字段（`Inbound` 这一个 def 下就挂着 19 个分支）。
/// 2. **分支判别符入作用域**：每个 `oneOf` 分支带 `properties.type.const`（如 `"tun"`），
///    据此把作用域记成 `Inbound[tun]`。不这么做的话所有入站类型会被压成同一个 `Inbound.<字段>`：
///    字段从一个协议挪到另一个协议、或某协议整支被删而别处恰好同名，**清单一个字都不变**。
///    用 `const` 的值而不是分支下标，是因为下标会随上游注册顺序漂，值不会。
/// 3. **取值域另出一行**（`{scope}.{k} = [...]`，见 [`collect_domain`]）：只钉存在性的话，
///    「字段还在、但某个 enum 取值没了」结构性看不见 —— 而那正是最难查的一类
///    （配置照常生成、没覆盖到该取值的 `check` 照样 rc=0，用户恰好选中它时才炸）。
fn collect_props(node: &serde_json::Value, scope: &str, out: &mut Vec<String>) {
    if let serde_json::Value::Array(items) = node {
        for v in items {
            collect_props(v, scope, out);
        }
        return;
    }
    let serde_json::Value::Object(map) = node else {
        return;
    };
    let branch = map
        .get("properties")
        .and_then(|p| p.get("type"))
        .and_then(|t| t.get("const"))
        .and_then(|c| c.as_str());
    let scoped: String;
    let scope = match branch {
        Some(c) => {
            scoped = format!("{scope}[{c}]");
            scoped.as_str()
        }
        None => scope,
    };
    if let Some(serde_json::Value::Object(props)) = map.get("properties") {
        for (k, sub) in props {
            out.push(format!("{scope}.{k}"));
            // 分支判别符（`type` 的 const）已经写进作用域名了，再收一遍是纯重复。
            // 但 `type` 也可能挂**真的** enum（如 `DNSRule[…].type = ["default",""]`），
            // 故只在「这个 const 就是本节点的判别符」时跳过，不按字段名一刀切。
            if branch.is_some() && k == "type" {
                continue;
            }
            let mut domain = std::collections::BTreeSet::new();
            collect_domain(sub, &mut domain);
            if !domain.is_empty() {
                out.push(format!(
                    "{scope}.{k} = [{}]",
                    domain.into_iter().collect::<Vec<_>>().join(",")
                ));
            }
        }
    }
    for (k, v) in map {
        // `properties` 的值本身是「字段名 → 子 schema」的映射，字段名不是 schema 关键字；
        // 已在上面收过，再递归进去会把子 schema 里的嵌套字段挂到同一个作用域名下。
        // 那不是本门要钉的粒度（会把 diff 噪声放大一个量级），故跳过。
        if k != "properties" {
            collect_props(v, scope, out);
        }
    }
}

/// 跑 `sing-box schema` 并抽出排序去重的属性路径清单。
///
/// **纯本地**：该子命令不读配置、不联网（`cmd/sing-box/cmd_schema.go` 由 `include.Context()`
/// 的注册表反射产出）。故本门不违反「禁跑触碰网络的测试」。
fn schema_surface(core: &Path) -> Vec<String> {
    let out = command_for_core(core)
        .arg("schema")
        .output()
        .unwrap_or_else(|e| panic!("跑 `{} schema` 失败：{e}", core.display()));
    assert!(
        out.status.success(),
        "`{} schema` 退出码非零：{:?}\nstderr: {}",
        core.display(),
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("`sing-box schema` 的输出不是合法 JSON");
    let defs = doc
        .get("$defs")
        .and_then(|v| v.as_object())
        .expect("`sing-box schema` 输出里没有 `$defs`");
    let mut paths = Vec::new();
    for (name, body) in defs {
        collect_props(body, name, &mut paths);
    }
    assert!(!paths.is_empty(), "`sing-box schema` 的 `$defs` 没有属性");

    // 根属性不在类型池里；移除 `$defs` 后再遍历根，避免重复收集。
    let mut root = doc;
    root.as_object_mut()
        .expect("`sing-box schema` 的根不是对象")
        .remove("$defs");
    let before = paths.len();
    collect_props(&root, ROOT_SCOPE, &mut paths);
    assert!(paths.len() > before, "`sing-box schema` 的根对象没有属性");
    paths.sort_unstable();
    paths.dedup();
    paths
}

#[test]
fn bundled_core_config_schema_surface_reports_drift() {
    let Some(core) = core_or_skip("配置 schema 快照") else {
        return;
    };

    let paths = schema_surface(&core);
    let fixture_path = repo_root().join("crates/config-engine").join(FIXTURE);
    let rendered = paths.join("\n") + "\n";

    if std::env::var("POLARIS_REGEN_SCHEMA_SURFACE").is_ok_and(|v| v == "1") {
        std::fs::create_dir_all(fixture_path.parent().expect("夹具目录")).expect("建夹具目录失败");
        std::fs::write(&fixture_path, &rendered).expect("写夹具失败");
        eprintln!(
            "已更新夹具 {}（{} 行）。",
            fixture_path.display(),
            paths.len()
        );
        return;
    }

    let expected = std::fs::read_to_string(&fixture_path).unwrap_or_else(|e| {
        panic!(
            "读不到夹具 {}：{e}\n首次落地请跑 \
             `POLARIS_REGEN_SCHEMA_SURFACE=1 cargo test -p polaris-config-engine --test core_schema_surface`",
            fixture_path.display()
        )
    });

    if rendered == expected {
        return;
    }

    // 沿用快照提供增删明细，不把未使用的 Core 配置项当作发布阻塞。
    let have: std::collections::BTreeSet<&str> = rendered.lines().collect();
    let want: std::collections::BTreeSet<&str> = expected.lines().collect();
    let added: Vec<&&str> = have.difference(&want).collect();
    let removed: Vec<&&str> = want.difference(&have).collect();
    eprintln!(
        "随包核配置 schema 有变化，仅供审查（新增 {} 条 / 移除 {} 条）。\n\
         新增（最多 40 条）：{:?}\n移除（最多 40 条）：{:?}\n\
         审查后可更新夹具：\n\
         `POLARIS_REGEN_SCHEMA_SURFACE=1 cargo test -p polaris-config-engine --test core_schema_surface`",
        added.len(),
        removed.len(),
        added.iter().take(40).collect::<Vec<_>>(),
        removed.iter().take(40).collect::<Vec<_>>(),
    );
}

/// 合成片段验证取值域变化不会被同名属性掩盖，无需随包核。
#[test]
fn the_domain_dimension_catches_value_only_narrowing() {
    let collect = |v: &serde_json::Value| {
        let mut out = Vec::new();
        collect_props(v, "Inbound", &mut out);
        out.sort();
        out
    };
    let only_paths = |v: &[String]| -> Vec<String> {
        v.iter().filter(|s| !s.contains(" = [")).cloned().collect()
    };

    let wide = serde_json::json!({
        "properties": {
            "type": { "const": "tun" },
            "stack": { "enum": ["system", "gvisor", "mixed"] }
        }
    });
    let narrow = serde_json::json!({
        "properties": {
            "type": { "const": "tun" },
            "stack": { "enum": ["gvisor", "mixed"] }
        }
    });
    let (a, b) = (collect(&wide), collect(&narrow));

    // 路径维一模一样 —— 这正是旧判据看不见它的原因，也是本条存在的理由。
    assert_eq!(
        only_paths(&a),
        only_paths(&b),
        "两份片段的路径维本就该相同，不同说明这条对照没打在取值域上"
    );
    // 取值域维必须把它抓出来。
    assert_ne!(
        a, b,
        "enum 取值域收窄没有被抽取器看见 —— 新加的这一维没有牙"
    );
    assert!(a.contains(&r#"Inbound[tun].stack = ["gvisor","mixed","system"]"#.to_owned()));

    // 判别符 `type` 的 const 已写进作用域名，不重复收；但**真的** enum 仍要收。
    let discriminator_only = collect(&serde_json::json!({
        "properties": { "type": { "const": "tun" }, "listen": { "type": "string" } }
    }));
    assert!(!discriminator_only
        .iter()
        .any(|s| s.starts_with("Inbound[tun].type = ")));
    let real_type_enum = collect(&serde_json::json!({
        "properties": { "type": { "enum": ["default", ""] } }
    }));
    assert!(real_type_enum.contains(&r#"Inbound.type = ["","default"]"#.to_owned()));

    // 取值域挂在 anyOf/items 里层（「标量或标量数组」两副面孔）也要下钻到。
    let nested = collect(&serde_json::json!({
        "properties": {
            "network": { "anyOf": [ { "enum": ["tcp", "udp"] }, { "items": { "enum": ["tcp", "udp"] } } ] }
        }
    }));
    assert!(nested.contains(&r#"Inbound.network = ["tcp","udp"]"#.to_owned()));

    // 但不得钻进下一级字段的 `properties` —— 那是它们自己作用域的事。
    let nested_object = collect(&serde_json::json!({
        "properties": { "tls": { "properties": { "min_version": { "enum": ["1.2", "1.3"] } } } }
    }));
    assert!(
        !nested_object
            .iter()
            .any(|s| s.starts_with("Inbound.tls = [")),
        "把下一级字段的取值域挂到了父字段名下：{nested_object:?}"
    );
}
