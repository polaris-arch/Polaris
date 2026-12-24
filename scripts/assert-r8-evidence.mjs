#!/usr/bin/env node
// Verify the origin of R8 rules and the retained members referenced by native code.
// Configuration establishes attribution. Seeds show whether those rules matched the real members.
// Usage: node scripts/assert-r8-evidence.mjs [mapping-directory] [product-rule-file]

import { readFileSync, existsSync } from "node:fs";
import { resolve, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const REPO = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const DEFAULT_MAPPING_DIR = "app/mobile/android/app/build/outputs/mapping/arm64Release";
const DEFAULT_OWN_RULES = "app/mobile/android/app/proguard-rules.pro";

/** R8 段落标记的两句原文（`-printconfiguration` 每一段规则前后各写一行）。 */
const SECTION_START = "The proguard configuration file for the following section is";
const SECTION_END = "End of content from";

const PRODUCT_RULES = "proguard-rules.pro";
const RETIRED_RULES = ["proguard-tauri.pro", "proguard-wry.pro"];
export const OWN_RULE_FILE_NAMES = Object.freeze([PRODUCT_RULES]);

export const EXTERNAL_SOURCE = "<外部来源>";

// The output must attribute the product rules and libbox consumer rules to their actual sources.
export const CONFIGURATION_NEEDLES = Object.freeze([
  ["-keep class org.rustls.platformverifier", PRODUCT_RULES, "平台 TLS 校验器 JNI"],
  ["io.nekohasekai", EXTERNAL_SOURCE, "libbox.aar 的 consumer proguard.txt"],
  ["-dontwarn java.beans.ConstructorProperties", PRODUCT_RULES, "Jackson 在 Android 缺失的可选 JDK 类"],
  ["void nativeWindowCommandResult(int, java.lang.String, java.lang.String);", PRODUCT_RULES, "NativeActivity 命令与文件回执"],
  ["void nativeLifecycleChannelData(java.lang.String);", PRODUCT_RULES, "同一个已发布 Rust 运行时的 Android 生命周期通知"],
  ["@com.polaris2.app.vpn.Command", PRODUCT_RULES, "原生命令反射入口"],
]);

/**
 * Exact declaring class and full signature, tolerant only of whitespace/semicolon.
 */
export function seedMatches(line, parts) {
  const match = /^([^:]+?)(?:\s*:\s*(.+))?$/.exec(line.trim());
  if (!match || match[1].trim() !== parts[0]) return false;
  if (parts.length === 1) return true;
  const normalize = (s) => s.trim().replace(/;$/, '').replace(/\s+/g, ' ')
    .replace(/\s*([(),])\s*/g, '$1');
  return match[2] !== undefined && normalize(match[2]) === normalize(parts[1]);
}

const NATIVE_ACTIVITY = "com.polaris2.app.PolarisNativeActivity";
export const SEED_NEEDLES = Object.freeze([
  [["org.rustls.platformverifier.CertificateVerifier"], "Rust 按名称加载的系统证书校验器"],
  [["com.polaris2.app.PolarisTls"], "平台 TLS 初始化 JNI"],
  [[NATIVE_ACTIVITY, "void dispatchSystemCommand(int, java.lang.String, java.lang.String)"], "正式系统命令入口"],
  [[NATIVE_ACTIVITY, "void nativeWindowCommandResult(int, java.lang.String, java.lang.String)"], "普通命令与文件选择回执"],
  [[NATIVE_ACTIVITY, "void nativeLifecycleChannelData(java.lang.String)"], "原生服务生命周期回执"],
  [[NATIVE_ACTIVITY, "int[] readViewport()"], "窗口折叠、系统安全区与键盘回读"],
]);

/** 剥掉 `#` 行注释（ProGuard / R8 配置的唯一注释形态），保行结构。 */
export function stripHashComments(source) {
  return source
    .split("\n")
    .map((line) => {
      const at = line.indexOf("#");
      return at === -1 ? line : line.slice(0, at);
    })
    .join("\n");
}

/**
 * 把 configuration.txt 按 R8 的段落标记切成 `[{ source, body }]`。
 *
 * `source` 是那一段规则的来源文件路径（R8 写在 `# The proguard configuration file for the
 * following section is <路径>` 里）；没有标记罩着的内容 `source` 为 `null`。
 * `body` 是那一段**剥掉 `#` 注释之后**的正文 —— 注释里写着的同一句话不许给针作证。
 */
export function parseConfigurationSections(configuration) {
  const sections = [];
  let current = { source: null, lines: [] };
  const flush = () => {
    if (current.lines.length > 0) sections.push(current);
  };
  for (const line of configuration.split("\n")) {
    const trimmed = line.trim();
    if (trimmed.startsWith("#")) {
      const body = trimmed.replace(/^#+\s*/, "");
      if (body.startsWith(SECTION_START)) {
        flush();
        current = { source: body.slice(SECTION_START.length).trim(), lines: [] };
        continue;
      }
      if (body.startsWith(SECTION_END)) {
        flush();
        current = { source: null, lines: [] };
        continue;
      }
    }
    current.lines.push(line);
  }
  flush();
  return sections.map((section) => ({
    source: section.source,
    body: stripHashComments(section.lines.join("\n")),
  }));
}

/** 这一段的来源符不符合某根针的期望来源。 */
export function sourceMatches(source, expected) {
  if (source === null) return false;
  if (expected === EXTERNAL_SOURCE) {
    return ![...OWN_RULE_FILE_NAMES, ...RETIRED_RULES].some((own) => source.includes(own));
  }
  return source.includes(expected);
}

/** 从规则文件里取出「只由注释构成」的行（去掉 `#` 与首尾空白后仍足够长的那些）。 */
export function commentOnlyLines(source, minLength = 24) {
  return source
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.startsWith("#"))
    .map((line) => line.replace(/^#+\s*/, "").trim())
    .filter((line) => line.length >= minLength);
}

/**
 * 判据本体。返回 `{ problems, notes }`；`problems` 非空即失败。
 *
 * @param {{configuration: string, seeds: string, ownRules: string}} input
 */
export function assertR8Evidence({ configuration, seeds, ownRules }) {
  const problems = [];
  const notes = [];

  // ── 取材面自检：空面上任何「含某串」的断言都恒假、任何「不含」都恒真 ──
  if (configuration.trim() === "") {
    problems.push("configuration.txt 是空的 —— R8 没写出配置，下面全部判据作废。");
  }
  if (seeds.trim() === "") {
    problems.push("seeds.txt 是空的 —— R8 一条 keep 都没命中，或产物路径变了。");
  }
  if (problems.length > 0) return { problems, notes };

  const configFace = stripHashComments(configuration);
  if (!configFace.includes("-keep") && !configFace.includes("-dontwarn")) {
    problems.push(
      "剥掉注释之后的 configuration.txt 里一条 `-keep` / `-dontwarn` 都没有 —— " +
        "取材面塌了（剥离器吃过头，或这份文件根本不是 R8 的配置转储）。",
    );
    return { problems, notes };
  }

  // ── ① 注释确实被剥掉了：拿本仓自己的注释行做正向对照 ──
  //
  // 这不是可有可无的一步。本判据存在的直接原因就是「针命中的是本仓注释里的同一句话」，
  // 而「剥离到底有没有发生」在结果上与「R8 本来就不带注释」长得一模一样。
  const ourComments = commentOnlyLines(ownRules);
  const carried = ourComments.filter((line) => configuration.includes(line));
  if (carried.length === 0) {
    notes.push(
      "R8 这一版的 configuration.txt 里找不到本仓规则文件的注释原文 —— " +
        "剥注释这一步这次没有实际作用（留着：它守的是 R8 换实现后又开始抄注释这一形）。",
    );
  } else {
    const survivors = carried.filter((line) => configFace.includes(line));
    if (survivors.length > 0) {
      problems.push(
        `剥注释没生效：本仓 proguard-rules.pro 的 ${survivors.length} 行注释原文仍留在判定面上，` +
          `例如「${survivors[0].slice(0, 60)}」。注释里写着的同一句话会把针喂绿。`,
      );
    } else {
      notes.push(
        `R8 把本仓 ${carried.length} 行注释原文抄进了 configuration.txt，判定面已把它们剥掉。`,
      );
    }
  }

  // ── ② 规则文本到没到 R8，**而且是从该来的那一份文件来的** ──
  const sections = parseConfigurationSections(configuration);
  const attributed = sections.filter((section) => section.source !== null);
  if (attributed.length === 0) {
    problems.push(`configuration.txt 里一个段落标记都没有，无法核对 R8 规则来源。期望 # ${SECTION_START} <路径>。`);
    return { problems, notes };
  }
  notes.push(
    `configuration.txt 的来源段：${attributed.map((section) => section.source).join(" | ")}`,
  );
  for (const name of RETIRED_RULES) {
    if (attributed.some((section) => section.source.includes(name))) {
      problems.push(`configuration.txt 仍包含旧 Android WebView 规则 \`${name}\`。`);
    }
  }
  // The checked-in product rules and the AGP defaults must both reach release R8.
  for (const name of [...OWN_RULE_FILE_NAMES, "proguard-android-optimize.txt"]) {
    if (!attributed.some((section) => section.source.includes(name))) {
      problems.push(`configuration.txt 的来源段里没有 \`${name}\` —— 这份规则整体没进 R8。`);
    }
  }
  for (const [needle, expectedSource, why] of CONFIGURATION_NEEDLES) {
    const matching = attributed.filter((section) => sourceMatches(section.source, expectedSource));
    const hasNeedle = (section) => section.body.replace(/\s+/g, "").includes(needle.replace(/\s+/g, ""));
    const hits = matching.filter(hasNeedle);
    if (hits.length === 0) {
      const elsewhere = sections.filter(hasNeedle);
      const hint =
        elsewhere.length > 0
          ? `（它出现在别的段里：${elsewhere.map((s) => s.source ?? "<无归属>").join(" | ")} ——` +
            "那不算数，见下面这条针的登记理由）"
          : "（整份文件的任何一段里都没有它）";
      problems.push(
        `configuration.txt 里来源为 \`${expectedSource}\` 的段落（剥注释后）中没有 ` +
          `\`${needle}\`${hint} —— 它证明的是：${why}`,
      );
    } else {
      notes.push(
        `configuration.txt  ${needle} ← ${hits.map((section) => section.source).join(" | ")}`,
      );
    }
  }

  // ── ③ 规则到底保住了什么：seeds.txt ──
  const seedLines = seeds.split("\n").map((l) => l.trim()).filter(Boolean);
  for (const [parts, why] of SEED_NEEDLES) {
    const matched = seedLines.filter((line) => seedMatches(line, parts));
    if (matched.length === 0) {
      problems.push(
        `seeds.txt 里没有同时含 ${parts.map((p) => `\`${p}\``).join(" 与 ")} 的行 —— ` +
          `这条 keep 规则一个东西都没保住。它守的是：${why}`,
      );
    } else {
      notes.push(`seeds.txt        ${parts.join(" + ")} × ${matched.length}`);
    }
  }

  return { problems, notes };
}

function readOrDie(path, why) {
  if (!existsSync(path)) {
    console.error(`::error::assert-r8-evidence: 取材点不在场：${path}\n  ${why}`);
    process.exit(1);
  }
  return readFileSync(path, "utf8");
}

function main(argv) {
  const mappingDir = resolve(REPO, argv[0] ?? DEFAULT_MAPPING_DIR);
  const ownRulesPath = resolve(REPO, argv[1] ?? DEFAULT_OWN_RULES);
  const configuration = readOrDie(
    join(mappingDir, "configuration.txt"),
    "R8 的 `-printconfiguration` 转储。不在 = R8 没跑，或 AGP 改了产物路径。",
  );
  const seeds = readOrDie(
    join(mappingDir, "seeds.txt"),
    "R8 的 `-printseeds` 转储（每条 keep 规则实际命中的类与成员）。",
  );
  const ownRules = readOrDie(ownRulesPath, "本仓入库的规则文件，只用作剥注释的正向对照。");

  const { problems, notes } = assertR8Evidence({ configuration, seeds, ownRules });
  for (const note of notes) console.log(`  · ${note}`);
  if (problems.length === 0) {
    console.log(`assert-r8-evidence: ${mappingDir} 的产物级判据全部通过。`);
    return 0;
  }
  for (const problem of problems) console.error(`::error::assert-r8-evidence: ${problem}`);
  return 1;
}

if (process.argv[1] && resolve(process.argv[1]) === resolve(fileURLToPath(import.meta.url))) {
  process.exit(main(process.argv.slice(2)));
}
