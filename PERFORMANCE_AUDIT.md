# iFinder 全仓性能与稳定性审校

状态 **进行中，完整验收未通过**。本文件保存审查覆盖、工作区基线、测量证据与恢复入口。

## 范围和覆盖

| 范围 | 状态 |
| --- | --- |
| rf-app、rf-mac、rf-core | 待逐文件检查 |
| rf-everything、MacEverything/Core、C/C++ FFI | 待逐文件检查 |
| rf-player、rf-archive、原生桥接 | 待逐文件检查 |
| 构建、打包、依赖、后台任务、平台适配及其上游历史 | 待检查 |

## 问题与修复

开始审计前工作区已有 49 个受 Git 追踪的文件处于修改状态，保留这些改动。新增问题、严重程度、架构分析和修复证据在本文件逐项记录。

## 性能与验收

历史线索为已安装进程 RSS 429 MiB、Physical Footprint 203 MB、Malloc Large 112 MB。尚未绑定本轮版本与二进制哈希，待重测并采集分配归因。

所有验收项暂为待验证。主要红线为长期空闲、日用、搜索 Physical Footprint 分别不超过 100、150、250 MB，长期空闲 CPU 低于单核 0.5%，冷启动、退出 P95 不超过 1 s、500 ms。其余操作延迟、内存场景、CPU、帧时间、磁盘 I/O 和索引项采用本次任务原始验收表。搜索生命周期以至少 20 轮为准，根目录完整重扫至少 3 轮。

## 待执行和恢复入口

核对构建、安装及运行身份，采集基线。优先检查退出、启动、搜索载入/卸载与索引更新。随后执行核心功能、权限、故障恢复、长稳及性能全部验收场景。当前阻塞待环境探测。

## 第 1 轮记录

- iFinder Git 根为工作区下的 `iFinder/`，基线 HEAD 为 `cf3ff39115d90ef1d963fbe58064455c46b006e3`，Brysk macOS 分支共同祖先为 `d48f5187bc872b1bb0b77a63a137b61cfb4912fc`。外部 MacEverything HEAD 为 `dccc495eecaeb57ea1df1a505496f66a458501ed`，且 Core 含本地修改。将这两个工作树的实际源码均纳入范围。
- 部分覆盖：已检查 `rf-everything/src/lib.rs` 的 Rust 所有权与锁，`ffi/rf_everything_ffi.{h,cpp}` 的创建、销毁和状态边界，`build.rs` 的外部依赖定位，`rf-app/src/{lib,maceverything,settings,settings_view,address_cmd,workspace}.rs` 相关入口，`rf-mac/src/thumbs.rs` 的调度与测试，以及 MacEverything `ServiceEngine.cpp` 的停机。上述均为定点检查，未计作整文件或整模块覆盖。
- 高风险，未修：外部 Core `ServiceEngine::shutdown` 的 GCD 等待三秒超时后继续压缩并释放引擎、队列和同步对象，后台闭包仍可持有 `this`。应先审查监听与 mutationQueue 的提交和回调屏障，再建立完整的取消、停产、排空、刷盘、销毁顺序。对外部源文件无写权限，已用不截断的写打开确认返回 EPERM。强制全量 compact 亦需实际归因。
- 已修改：索引状态卡读取独立的原子加载状态，绕开冷加载占用的 slot 锁。原有配置调用仍使用同步接口，以保留切换/初始化行为，排除设置与初始化竞争待重构。清除 Rust 与外层 C++ 重复的全局压力回收调用，Core 仍有一次回收，待实测。
- 已修并验证：前往文件夹对话框使用纯位置解析及导航。此前调用地址栏命令入口并触发既有隔离约束测试失败。定向测试由失败转为 1 通过。
- 缩略图：基线全仓测试的三个 FIFO 用例可无限阻塞，当前生产解码路径可以完全绕过 FIFO。改用真实调度器配合有超时的受控解码，继续验证去重、优先级与取消。待以本轮测试输出确认。
- 功能约束冲突：已有 `rf-archive/src/sevenzip.rs` 直接执行随包的 7zz，已安装包及现有构建脚本亦包含 7zz。与此前禁用 7-Zip 的要求冲突。先列出格式、加密、分卷和改包路径的替代能力，并验证功能等价再迁移。
- 基线测试：`cargo test --workspace --locked --offline --target aarch64-apple-darwin --no-fail-fast`。rf-app 278 通过、19 失败、3 忽略，包含 macOS FSEvent 无法启动、继承的 Windows 路径/配置/图标假设和已定位的地址栏入口漏洞。rf-archive 各套件 62、7、3 通过，rf-core 207 通过。rf-everything 暂无 Rust 单元测试。rf-mac 部分原生测试失败且上述 FIFO 挂起。
- 安装包只读基线：`/Applications/iFinder.app/Contents/MacOS/ifinder`，build 115，SHA-256 `7f965418fa320eba2bd8149b68fe4102ede69b0aedbc5b8ef8c8c4a5c72859af`。现有索引 `index.v6` 为 75,696,211 bytes，未核对条目数、重复及测试进程身份，不能判定达标。
- 实测环境限制：`ps` 被拒绝，`pgrep` 无法获取进程列表，`footprint -p $$` 连当前 shell 也返回 Operation not permitted，`xcrun xctrace list devices` 无法写入 Instruments 缓存。当前没有可用于验收的 Physical Footprint、CPU、延迟、帧时间、I/O、分配栈或能耗数据。
- 待执行：补齐各模块源码覆盖与有效 macOS fixture，跑完 20 轮加载/卸载、3 次根重扫、索引变更与所有 GUI 回归，包含权限、压力和故障恢复。在可写 MacEverything Core 且可采集应用进程的环境中，优先处理停机生命周期，再构建同源包核对签名后哈希并采集冷启动和搜索前后基线。

## 第 2 轮记录

- 已修并验证：`rf-app/src/folder_view/sort_ext.rs` 的直接子项标签排序仍使用反斜线进行前缀查找，普通 macOS 路径的标签无法命中。改用正斜线，保留有序范围查询，使用 macOS 路径验证直接子项、根目录、子目录排除及最终排序。
- 已修改：`rf-mac/src/thumbs.rs` 对非普通文件采用图标路径，避免把特殊文件提交给 Quick Look 或完整图像解码。RGBA 转 BGRA 复用像素缓冲区，省去一份像素复制。三个缩略图调度用例均通过。真实 decode、I/O 和内存收益仍待测。
- 已修改：搜索索引目录和日志与调试构建、显式 `RUSTYFILES_CONFIG_DIR` 一并隔离。正常发行构建保留原存储位置，索引引擎额外排除本次进程实际使用的索引目录。已编译，运行态缓存隔离仍待测试。
- 已修改：`rf-mac/src/clipboard.rs` 按完整 ASCII 转义解析剪贴板文件 URL，避免裸百分号紧接中文时按非 UTF-8 边界切片并崩溃。增加正常转义与异常 Unicode 输入回归。
- 已修正一批继承用例的 Windows 夹具。覆盖路径解析、面包屑、压缩包导航、固定项、应用搜索、图标、属性列和外观配置；保留所有已知的原生环境失败与预览功能验收断言。
- 高风险功能缺口，未修：`rf-mac/src/stubs.rs` 的文档预览分类始终返回空；`rf-app/src/look/viewer.rs` 的既有预览优先级测试确认 DOCX 走 Hex 回退。需审查整个处理矩阵以及原生 Quick Look 的加载及取消路径。
- 架构问题，未修：`rf-app/src/folder_view/prop_cols.rs` 的属性列适用性可在首次渲染时调用 `statfs`，且探测根卷可能经 `rf-mac/src/drives.rs` 同步运行 `diskutil`。优先把分类与卷标签放到现有文件夹后台加载流程，再核查挂载变更与网络卷行为。
- 外部 Core 风险补充：`ServiceEngine+FSEvents.cpp` 的停机取消 debounce source 后直接清空指针，同时存在未归组的 mutation queue 回调。修复 Core 停机时须核对 source 的释放及回调屏障，单纯延长三秒等待无法覆盖这些回调。
- 实际启动探测：使用独立的 `RUSTYFILES_CONFIG_DIR`、短 `TMPDIR` 与本地临时目录启动已构建 arm64 二进制（SHA-256 `43f5046b3506d713f30deb3947b186b266be550ffc64f590b47656a3914bf727`）。短路径复测仍因沙箱拒绝 Unix socket 和 AppKit XPC，在 `gpui_macos::platform::MacPlatform::new → NSPasteboard::generalPasteboard` 收到 NULL，退出码 101。进程耗时 0.397 s，源码启动标记 0/1/3 ms，仅为失败路径记录。未出现首窗，计时不得用于冷启动验收。安装的应用未替换。
- 离线原生构建命令 `cargo build --locked --offline --target aarch64-apple-darwin -p rf-app -p rf-mac --bin ifinder --bin directlook --bin ifinder-finder-agent`。正常 .app 组装遇到 Sparkle 2.10.1 下载 DNS 失败，项目及相邻目录内未找到同一固定哈希的 tarball。未绕过包校验。
- 原始日志路径（本机临时目录）：`/tmp/ifinder-audit-baseline.log`、`/tmp/ifinder-audit-fixtures.log`、`/tmp/ifinder-audit-latest-test.log`、`/tmp/ifinder-audit-latest-build.log`、`/tmp/ifinder-audit-bundle.log`、`/tmp/ifinder-audit-smoke2.log`。这些路径可能随临时目录清理失效，关键输出已摘要进本文件。

## 当前验收面板

| 项目 | 状态 |
| --- | --- |
| 全仓源码和上游差异覆盖 | 未通过。只有本文件记录的定点范围完成部分审查 |
| 高风险缺陷 | 未通过。外部 Core 停机销毁与文档预览待修复 |
| 单元及集成回归 | 见本轮结果。原生 FSEvents、废纸篓及 IPC 仍有环境失败 |
| 原生 arm64 安装包及运行产物身份一致性 | 未通过。裸二进制可构建，包组装和正常 GUI 启动受阻 |
| 内存 8 场景与 112 MB Malloc Large 归因 | 未执行有效验收 |
| CPU 7 场景与能源、唤醒、线程、磁盘 I/O | 未执行有效验收 |
| 端到端交互 P50/P95/P99/最大值及 60/120 FPS | 未执行有效验收 |
| 索引大小、重复、写入、正确性、三次根重扫 | 索引文件有原始大小，剩余均未验收 |
| 20 轮引擎循环、长稳、权限、压力、异常退出恢复 | 未执行 |
| 预览、归档、文件操作、窗口、标签、双栏、菜单全流程 | 单元测试有部分覆盖，完整应用回归未执行 |

恢复后第一个代码动作是检查并保证 Core 停产、取消并排空两个队列之后才持久化及销毁。在当前权限下可继续独立审查 iFinder 源码和补充隔离测试。在具备桌面会话、诊断权限、已验证的 Sparkle 输入以及外部 Core 工作区写权限后，先重跑上述两个失败点，再进入同源安装与时序验收。

### 本轮收尾检查点

状态 **未完成，真实应用验收受阻**。最新全仓测试共 705 通过、7 失败、4 忽略。rf-app 为 295/2/3，rf-mac 为 115/5/1。七项失败中六项涉及当前环境中的 FSEvents（四项）、进程 IPC（单实例）或废纸篓，另一项为 DOCX 预览功能失败。rf-core 207 通过，rf-archive 三套件合计 72 通过，rf-player 三套件合计 16 通过。定向地址栏、标签排序、三项缩略图调度和 Unicode 剪贴板用例已通过。基线两次挂起测试已停止，后续全仓测试正常返回退出码 101 并列出完整失败项。

最新三份原生调试 Mach-O 已离线构建。对应 SHA-256 如下：

| 二进制 | SHA-256 |
| --- | --- |
| ifinder | `4c33fdb55ca62e0ed17209b765d9e5f75fea8fc4ebe1995c1860cb1b1ff9be5f` |
| directlook | `dc9838441797391a950f49134215b41e94dd5dcabb0967041e7be676c2d453a7` |
| ifinder-finder-agent | `437c985a3b039f0e1f977bf4703a42287c01c8e8d671abfbc206d675e555d51d` |

保留基线工作树改动及安装包，未签发版本。`git diff --check` 通过。当前实际约束阻断 GUI 时序、原生系统集成和外部 Core 源码修复。恢复时先在可编辑的 Core 及正常桌面会话重现停机与 watcher 行为，同时可独立推进普通目录属性分类异步化、隔离索引 fixtures 和文档预览。搜索性能专项的下一条源码线索为 FFI 在排除列表非空时以 `limit=0` 取全部匹配再过滤，默认配置就会走该分支。需在不损害排序及结果完整性的前提下，将排除判断推入有界查询，使用高召回查询对比分配、检索耗时与结果。
