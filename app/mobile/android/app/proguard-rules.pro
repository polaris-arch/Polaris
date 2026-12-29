# Add project specific ProGuard rules here.
# You can control the set of applied configuration files using the
# proguardFiles setting in build.gradle.
#
# For more details, see
#   http://developer.android.com/guide/developing/tools/proguard.html

# ── 出事之后还查得动：保留源文件名与行号 ───────────────────────────────────────
#
# 这两行原本是 AGP 模板里注释掉的占位（本仓从未打开过）。打开的理由不是洁癖：
# 本应用**第一次**在 R8 开着的情况下跑，而 R8 剪错任何一条反射面的症状都是 **release 独有**的
# 运行期异常（debug 不 minify，复现不出来）。没有 SourceFile + LineNumberTable，logcat 里只剩
# 混淆后的类名与「行号 0」，连「炸在哪一行」都读不出来 —— 唯一的取证入口就此关闭。
#
# 现有规则里**没有**这两条：AGP 默认档 `proguard-android-optimize.txt`
# （= gradle-8.11.0.jar 内 com/android/build/gradle/proguard-{header,common,optimizations}.txt，
# 已逐行读过）的 `-keepattributes` 清单只有 AnnotationDefault / EnclosingMethod / InnerClasses /
# RuntimeVisible* / Signature，不含 SourceFile 与 LineNumberTable；
#
# `-renamesourcefileattribute` 把源文件名统一改成常量 `SourceFile`：既拿到行号，又不把
# 原始文件名铺进包里。反混淆靠 build/outputs/mapping/<variant>/mapping.txt，不靠这个名字。
-keepattributes SourceFile,LineNumberTable
-renamesourcefileattribute SourceFile

# ── rustls-platform-verifier 的两个反射/JNI 面（release 开着 minify，必须显式 keep）──
#
# ① `org.rustls.platformverifier.CertificateVerifier`（来自 AAR）：Rust 侧经
#    `ClassLoader.loadClass("org.rustls.platformverifier.CertificateVerifier")` 加载，再按
#    **名字+签名**调它的静态方法（`verifyCertificateChain` 等），返回值是
#    `VerificationResult` / `StatusCode`。R8 看不见任何 Java 侧引用 ⇒ 不 keep 就整包被剪掉，
#    症状是 release 包每次 TLS 握手都报证书错（debug 包不 minify，因此这条只在 release 上有牙）。
# ② `com.polaris2.app.PolarisTls`：native 方法的名字就是 JNI 符号名的一部分
#    （`Java_com_polaris2_app_PolarisTls_initPlatformVerifier`），被重命名即找不到实现。
#
# 两条都写成 `{ *; }`：这两个类的成员**全部**只经反射 / JNI 触达，按成员挑等于挑一份必然漂移的清单。
-keep class org.rustls.platformverifier.** { *; }
-keep class com.polaris2.app.PolarisTls { *; }

# Rust invokes the annotated native command names. Jackson reads the command DTO fields.
-keepattributes RuntimeVisibleAnnotations
-keep @interface com.polaris2.app.vpn.Command
-keep @interface com.polaris2.app.vpn.InvokeArg
-keepclassmembers,allowoptimization class com.polaris2.app.vpn.PolarisVpnPlugin {
    @com.polaris2.app.vpn.Command void *(com.polaris2.app.vpn.NativeCommandRequest);
}
-keep,allowoptimization @com.polaris2.app.vpn.InvokeArg class * { *; }

# Rust reaches this Activity by fixed JNI names. Keep the product command
# dispatch, window state, result and lifecycle signatures in the release shrink.
-keep class com.polaris2.app.PolarisNativeActivity {
    public void dispatchSystemCommand(int, java.lang.String, java.lang.String);
    public int[] readViewport();
    public boolean drawingBufferResizing(int, int);
    public void onRenderedFrame(long, int, boolean, boolean, boolean, boolean);
    public java.lang.String backupResultSession(boolean);
    public long accessibilityRequested();
    public void backgroundFromRoot(long);
    public void onAccessibilitySnapshot(long, long, boolean, long, boolean, java.lang.String);
    private native void nativeBack(long);
    private native boolean nativeAccessibilityCurrent(long, boolean);
    private native boolean nativeAccessibilityAction(long, long, boolean, long, int, int);
    private static native void nativeWindowCommandResult(int, java.lang.String, java.lang.String);
    private static native void nativeLifecycleChannelData(java.lang.String);
    private static native boolean nativeOptionalAlertsEnabled();
}

# Jackson 的 Java7SupportImpl 探测下面两种可选注解，Android SDK 37 都没有。
# Java7Support 捕获探测失败，禁用 JavaBeans 支持后仍能读取原生命令 DTO。
# 抑制限这两个类，新增的缺失引用仍由 R8 报错。
-dontwarn java.beans.ConstructorProperties
-dontwarn java.beans.Transient

# ── 第三条：只以**数组形态**出现的元素类型，上一轮的取材面看不见 ────────────────
#
# `com.google.errorprone:error_prone_annotations:2.15.0` 的两个注解
# `IncompatibleModifiers` / `RequiredModifiers` 各有一个 `Modifier[] value()`，于是
# `javax/lang/model/element/Modifier` 在 class 文件里**只**以 `()[Ljavax/lang/model/element/Modifier;`
# 这个方法描述符的形态出现 —— 它不是一条 `CONSTANT_Class` 项，只按类型项取材的扫描器一个都收不到。
# 而 `platforms/android-36/android.jar` 的 `javax/lang/` 下**一个条目都没有**。
#
# 取证（2026-09-05 本机实测，face 与来源都写清楚）：
#   ① 谁引用：只有这两个注解类，各 1 处，且都在方法描述符里（上面那个形状）。
#   ② 它在不在包里：`com.google.errorprone:error_prone_annotations:2.15.0` 出现在
#      `:app:dependencies --configuration arm64ReleaseRuntimeClasspath` 的解析结果里 ⇒ 进 R8 输入。
#   ③ 有没有人替我们挡：那个 jar 里一条 consumer proguard 规则都没有（`proguard`/`.pro` 条目为 0）。
#   ④ 正向对照（证明这次扫描确实找得到东西）：同一次扫描把已知的
#      `java.beans.{ConstructorProperties,Transient}` 与 coroutines 那 4 条原样复现了出来。
#
# **没有实测的一件事**：R8 到底会不会为它硬失败。判断它的唯一地方是一次真实的 R8 运行
# （android.yml 的 release 冒烟腿），本机没有那份产物。加这一行的依据是同形先例：
# kotlinx-coroutines 自己的 consumer 规则里就带着
# `-dontwarn org.codehaus.mojo.animal_sniffer.IgnoreJRERequirement`，注释写的正是
# 「An annotation used for build tooling, won't be directly accessed」—— 注解侧的缺失类
# R8 是会报的。代价是一行；反方向的代价是首次 release 构建当场失败。
-dontwarn javax.lang.model.element.Modifier

# ── 姊妹腿：上一轮那句「已扫过一遍，不用加」是**错的**，这里如实改写 ──────────────
#
# 上一轮记的是：把 debug APK 的 11 份 dex 拆开，取「引用到的类型」减「包内定义的类型」再减
# android.jar，剩 15 个 —— 9 个 `dalvik/annotation/*`、2 个 java.beans、4 个
# `java.lang.instrument.{Instrumentation,ClassFileTransformer}` 与 `sun.misc.{Signal,SignalHandler}`
# （引用方 `kotlinx.coroutines.debug.AgentPremain`，coroutines 自己的
# `META-INF/com.android.tools/proguard/coroutines.pro` 里带着那 4 条 `-dontwarn`）。
# 那 15 个的结论今天仍成立，**但「一共只有 15 个」这句全称否定不成立**：那次的取材面只收
# 类型项，漏掉了只在方法/字段描述符里以数组形态出现的元素类型（上面第三条就是这么漏掉的）。
#
# 2026-09-05 的补扫（换了一个面，故两次互为独立对照）：
#   face  = `arm64ReleaseRuntimeClasspath` 上解析出的 78 个坐标对应的 66 份 jar/aar
#           ＋ `app/libs/libbox.aar` ＋ rustls-platform-verifier 的 aar；
#   提取  = 每份 class 的常量池，取 `CONSTANT_Class`（数组描述符**拆开**）
#           ＋ 每一条描述符形状的 UTF8 项里的 `L…;`；
#   判定  = 引用集 −（这批 archive 自己定义的 8186 个类）−（android-36 的 6227 个类）。
# 结果（剔掉构建期才生成的 `R` / `R$*` 之后）里，除本文件已处理的之外只剩四类，都不用加：
#   · `org.codehaus.mojo.animal_sniffer.IgnoreJRERequirement` —— coroutines 的 consumer 规则里
#     已有同名 `-dontwarn`（上面引的就是那一行）；
#   · `java.lang.invoke.{LambdaMetafactory,StringConcatFactory}` —— D8/R8 的 desugar 契约面，
#     不是缺失类；
#   · `com.android.tools.lint.**` / `com.intellij.**` —— 来自 aar 内的 `lint.jar`，
#     那份不进包也不进 R8（本次扫描面**比 R8 的输入宽**，这几条是这个宽出来的部分）；
#   · 四个像 `oadTask` / `inkedIterator` 的碎片 —— 正则在字符串常量上误命中，不是类型。
# 扫描只覆盖当时的依赖归档。应用自身的 Kotlin 类由正式 R8 构建核对。
