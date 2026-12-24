// Release R8 evidence requires both the owning rule source and exact JNI members.

import test from "node:test";
import assert from "node:assert/strict";

import {
  CONFIGURATION_NEEDLES,
  EXTERNAL_SOURCE,
  assertR8Evidence,
  commentOnlyLines,
  parseConfigurationSections,
  sourceMatches,
  seedMatches,
  stripHashComments,
} from "./assert-r8-evidence.mjs";

test("exact declaring class and full JNI overload; layout only normalized", () => {
  const owner = "com.polaris2.app.PolarisNativeActivity";
  const expected = [owner, "void nativeLifecycleChannelData(java.lang.String)"];
  assert.equal(seedMatches(`${owner}: void nativeLifecycleChannelData( java.lang.String );`, expected), true);
  for (const row of [
    `${owner}$Nested: void nativeLifecycleChannelData(java.lang.String)`,
    `prefix.${owner}: void nativeLifecycleChannelData(java.lang.String)`,
    `${owner}: void nativeLifecycleChannelData()`,
    `${owner}: boolean nativeLifecycleChannelData(java.lang.String)`,
  ]) assert.equal(seedMatches(row, expected), false);
});

/** 一份「什么都对」的 configuration.txt：正式规则各以**规则行**形态出现。 */
function goodConfiguration() {
  return [
    "# The proguard configuration file for the following section is app/proguard-rules.pro",
    "# libbox.aar 的 proguard.txt（go.** / io.nekohasekai.**）、androidx.webkit 1.14.0 的 proguard.txt",
    "-keepattributes SourceFile,LineNumberTable",
    "-keep class org.rustls.platformverifier.** { *; }",
    "-keep class com.polaris2.app.PolarisTls { *; }",
    "-keep class com.polaris2.app.PolarisNativeActivity {",
    "  void nativeWindowCommandResult(int, java.lang.String, java.lang.String);",
    "  void nativeLifecycleChannelData(java.lang.String);",
    "}",
    "-keepclassmembers class com.polaris2.app.vpn.PolarisVpnPlugin {",
    "  @com.polaris2.app.vpn.Command void *(com.polaris2.app.vpn.NativeCommandRequest);",
    "}",
    "-dontwarn java.beans.ConstructorProperties",
    "-dontwarn java.beans.Transient",
    "# End of content from app/proguard-rules.pro",
    "# The proguard configuration file for the following section is libbox.aar!proguard.txt",
    "-keep class io.nekohasekai.** { *; }",
    "-keep class go.** { *; }",
    "# The proguard configuration file for the following section is " +
      "app/build/intermediates/default_proguard_files/global/proguard-android-optimize.txt-8.11.0",
    "-keepclasseswithmembernames,includedescriptorclasses class * { native <methods>; }",
  ].join("\n");
}

/** 保留实际所需类与成员的 seeds.txt，不添加凑行数的符号。 */
function goodSeeds() {
  return [
    "org.rustls.platformverifier.CertificateVerifier",
    "org.rustls.platformverifier.CertificateVerifier: void <init>()",
    "org.rustls.platformverifier.VerificationResult",
    "com.polaris2.app.PolarisTls",
    "com.polaris2.app.PolarisTls: void initPlatformVerifier(android.content.Context)",
    "com.polaris2.app.PolarisNativeActivity: void dispatchSystemCommand(int, java.lang.String, java.lang.String)",
    "com.polaris2.app.PolarisNativeActivity: void nativeWindowCommandResult(int, java.lang.String, java.lang.String)",
    "com.polaris2.app.PolarisNativeActivity: void nativeLifecycleChannelData(java.lang.String)",
    "com.polaris2.app.PolarisNativeActivity: int[] readViewport()",
  ].join("\n");
}

/** 本仓规则文件的注释形态（真的会被 R8 抄进 configuration.txt 的那种）。 */
const OWN_RULES = [
  "# libbox.aar 的 proguard.txt（go.** / io.nekohasekai.**）、androidx.webkit 1.14.0 的 proguard.txt",
  "-keep class org.rustls.platformverifier.** { *; }",
].join("\n");

function run(overrides = {}) {
  return assertR8Evidence({
    configuration: goodConfiguration(),
    seeds: goodSeeds(),
    ownRules: OWN_RULES,
    ...overrides,
  });
}

test("完好的一对产物：零 problem", () => {
  const { problems } = run();
  assert.deepEqual(problems, [], problems.join("\n"));
});

test("B07 回放：io.nekohasekai 只出现在本仓注释里 ⇒ 必须红", () => {
  // libbox 的 consumer 规则整段没进 R8，只剩本仓 proguard-rules.pro 那行注释抄了过来。
  const polluted = goodConfiguration()
    .split("\n")
    .filter((line) => !line.startsWith("-keep class io.nekohasekai"))
    .concat(["# 反向对照：libbox.aar 的 proguard.txt 只有 go.** / io.nekohasekai.**"])
    .join("\n");
  const { problems } = run({ configuration: polluted });
  assert.equal(problems.length, 1, problems.join("\n"));
  // 断言的是「剥注释后的判定面里没有它」这一条，不是「随便哪条 problem 里提到了它」——
  // 后者会被「剥注释没生效」那条自检消息喂绿（它的引文里也带着这串）。
  assert.match(problems[0], /（剥注释后）中没有 `io\.nekohasekai`/);
});

test("B05 / M04 回放：keep 指向不存在的类 ⇒ configuration 照样有，seeds 说话", () => {
  const bogus = goodConfiguration().replace(
    "-keep class org.rustls.platformverifier.** { *; }",
    "-keep class org.rustls.platformverifier.NoSuchThing { *; }",
  );
  const seeds = goodSeeds()
    .split("\n")
    .filter((line) => !line.startsWith("org.rustls.platformverifier"))
    .join("\n");
  // configuration 这一侧仍然全绿 —— 这正是「文本到过 R8」证明不了的事。
  const configOnly = run({ configuration: bogus });
  assert.ok(
    !configOnly.problems.some((p) => p.includes("NoSuchThing")),
    "文本判据对这条变异是瞎的（这就是本判据要补的洞）",
  );
  const { problems } = run({ configuration: bogus, seeds });
  assert.equal(problems.length, 1, problems.join("\n"));
  assert.match(problems[0], /CertificateVerifier/);
});

test("NativeActivity 的实际回执成员必须保住", () => {
  const seeds = goodSeeds()
    .split("\n")
    .filter((line) => !line.includes("nativeWindowCommandResult"))
    .join("\n");
  const { problems } = run({ seeds });
  assert.equal(problems.length, 1, problems.join("\n"));
  assert.match(problems[0], /nativeWindowCommandResult/);
});

test("剥注释确实发生了：本仓注释原文被抄进来时也不该有 problem，且留下一条记录", () => {
  const { problems, notes } = run();
  assert.deepEqual(problems, []);
  assert.ok(
    notes.some((n) => n.includes("抄进了 configuration.txt")),
    `期望有一条「R8 抄了注释」的记录，实得：${notes.join(" | ")}`,
  );
});

test("空产物必须红，而不是在空面上恒真", () => {
  assert.match(run({ configuration: "" }).problems.join("\n"), /configuration\.txt 是空的/);
  assert.match(run({ seeds: "" }).problems.join("\n"), /seeds\.txt 是空的/);
});

test("configuration 全是注释 ⇒ 判定面塌了，当场红", () => {
  const { problems } = run({ configuration: "# 全是注释\n# 一条规则都没有\n" });
  assert.equal(problems.length, 1, problems.join("\n"));
  assert.match(problems[0], /取材面塌了/);
});

test("每一项 configuration 核对都能识别缺失规则（逐条删除对照）", () => {
  for (const [needle] of CONFIGURATION_NEEDLES) {
    const stripped = goodConfiguration()
      .split("\n")
      .filter((line) => !line.includes(needle))
      .join("\n");
    const { problems } = run({ configuration: stripped });
    assert.ok(
      problems.some((p) => p.includes(needle)),
      `删掉 \`${needle}\` 之后判据没红 —— 这根针没有牙`,
    );
  }
});

test("commentOnlyLines 只取注释行，且短注释不入对照面", () => {
  const long = "这是一行足够长的注释原文，长到能被当成正向对照使用，不会被最小长度过滤掉";
  const lines = commentOnlyLines(`# 短\n-keep class A\n# ${long}\n`);
  assert.deepEqual(lines, [long]);
});


// ══ A11：针必须分得清规则来自**哪一份**规则文件 ══════════════════════════════════

test("仅由外部规则段提供同名 JNI 成员时，归属核对失败", () => {
  const needle = "void nativeLifecycleChannelData(java.lang.String);";
  const configuration = goodConfiguration().split("\n")
    .filter((line) => !line.includes(needle))
    .concat([
      "# The proguard configuration file for the following section is unexpected.aar!proguard.txt",
      "-keep class com.polaris2.app.PolarisNativeActivity {",
      `  ${needle}`,
      "}",
      "# End of content from unexpected.aar!proguard.txt",
    ]).join("\n");
  assert.ok(stripHashComments(configuration).includes(needle));
  const { problems } = run({ configuration });
  assert.equal(problems.length, 1, problems.join("\n"));
  assert.match(problems[0], /nativeLifecycleChannelData/);
  assert.match(problems[0], /别的段里/);
});

test("外部来源的针被抄进本仓自己那一段 ⇒ 不算数，必须红", () => {
  // libbox 的 consumer 规则一条没进 R8，但有人把同一条抄进了 proguard-rules.pro。
  const moved = goodConfiguration()
    .split("\n")
    .filter((line) => !line.startsWith("-keep class io.nekohasekai"))
    .map((line) =>
      line === "-dontwarn java.beans.Transient"
        ? "-dontwarn java.beans.Transient\n-keep class io.nekohasekai.** { *; }"
        : line,
    )
    .join("\n");
  assert.ok(stripHashComments(moved).includes("io.nekohasekai"), "全文里确实还有这串");
  const { problems } = run({ configuration: moved });
  assert.equal(problems.length, 1, problems.join("\n"));
  assert.match(problems[0], /io\.nekohasekai/);
  assert.match(problems[0], /别的段里/);
});

test("旧生成的规则段若进入正式产物则失败", () => {
  for (const stale of ["proguard-tauri.pro", "proguard-wry.pro"]) {
    const configuration = [goodConfiguration(),
      `# The proguard configuration file for the following section is app/${stale}`,
      "-keep class com.polaris2.app.RustWebView { *; }",
      `# End of content from app/${stale}`,
    ].join("\n");
    const { problems } = run({ configuration });
    assert.equal(problems.length, 1, problems.join("\n"));
    assert.ok(problems[0].includes(stale));
  }
});

test("configuration.txt 没有段落标记 ⇒ 归不了因，当场红（不退化成全文匹配）", () => {
  const flat = goodConfiguration()
    .split("\n")
    .filter((line) => !line.trim().startsWith("#"))
    .join("\n");
  const { problems } = run({ configuration: flat });
  assert.equal(problems.length, 1, problems.join("\n"));
  assert.match(problems[0], /一个段落标记都没有/);
});

test("段落切分自检：来源取得到，End of content 之后的内容不归任何来源", () => {
  const sections = parseConfigurationSections(
    [
      "# The proguard configuration file for the following section is a/one.pro",
      "-keep class A",
      "# End of content from a/one.pro",
      "-keep class Orphan",
      "# The proguard configuration file for the following section is b/two.pro",
      "# 注释里也写着 -keep class A",
      "-keep class B",
    ].join("\n"),
  );
  assert.deepEqual(
    sections.map((section) => section.source),
    ["a/one.pro", null, "b/two.pro"],
  );
  assert.ok(sections[0].body.includes("-keep class A"));
  assert.ok(sections[1].body.includes("-keep class Orphan"));
  // 段内注释同样被剥掉：注释里那句 `-keep class A` 不许给 b/two.pro 那一段作证。
  assert.ok(!sections[2].body.includes("-keep class A"));
  assert.ok(sections[2].body.includes("-keep class B"));
  // 来源判定：本仓规则不算「外部来源」。
  assert.ok(sourceMatches("app/proguard-rules.pro", "proguard-rules.pro"));
  assert.ok(!sourceMatches("app/proguard-rules.pro", EXTERNAL_SOURCE));
  assert.ok(sourceMatches("libbox.aar!proguard.txt", EXTERNAL_SOURCE));
  assert.ok(!sourceMatches(null, EXTERNAL_SOURCE));
});
