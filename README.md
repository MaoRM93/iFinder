<p align="center">
<img width="128" height="128" alt="000000" src="https://github.com/user-attachments/assets/9c34ed4d-a386-4777-864e-f8feb3f4e107" />
</p>

<h1 align="center">iFinder</h1>

<p align="center">
  一款专为 macOS 打造的高性能原生文件管理器，基于 Rust 与 GPUI 构建。<br>
  兼具双栏标签体验、高速实时索引、DirectLook 即时预览与独立文件传输引擎。
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Platform-macOS%2013.0%2B-black?logo=apple" alt="macOS 13.0+">
  <img src="https://img.shields.io/badge/Written%20in-Rust%202024-orange?logo=rust" alt="Rust 2024">
  <img src="https://img.shields.io/badge/Version-101.0.0.105-blue" alt="Version 101.0.0.105">
  <img src="https://img.shields.io/badge/License-MIT-green" alt="MIT License">
</p>

---

## 项目简介

**iFinder** 是一款面向 macOS（支持 Apple Silicon 与 Intel，要求 macOS 13.0 及以上）的现代文件管理器。项目基于 [Brysk](https://github.com/rexmont/brysk) 与 [rustyfiles](https://github.com/gelenmedya/rustyfiles) 深度重构与定制，移除了非 macOS 冗余组件，围绕 macOS 原生文件系统、快捷键习惯与桌面工作流进行了持续优化，并可以与开发者旗下的 MacEverything 等工具实现联动。

## 核心特性

### 1. 高效浏览与工作区管理
- **多标签与双栏模式（Dual Pane）**：支持标签页管理、已保存会话（Session）的保存与恢复，以及单窗口左右双栏并行操作与跨面板复制/移动。
- **多样视图与分组**：支持**详情、列表、卡片、网格、分栏**五种布局模式；支持按名称、类型、修改/创建日期、年/月/日、大小、标签及所在文件夹等多种维度分组。
- **可调列宽与持久化**：详情列表与主页「最近访问」列表均支持拖拽表头分隔线实时调整列宽，并自动持久化保存。
- **主页快速访问与别名跳转**：支持将常用目录固定至侧边栏或主页快速访问，支持为文件夹设置 `@别名` 并在地址栏快速直达。

### 2. 高速检索与即时预览
- **实时文件名索引**：内置本地名称索引并结合 macOS `FSEvents` 实时增量更新，支持从搜索索引中排除指定目录，同时支持应用检索与浏览器书签检索。
- **DirectLook 快速预览**：按下 `Space` 即可毫秒级预览图片、音视频、PDF、文本/代码、压缩包、邮件等常见格式，无需启动外部应用。
- **磁盘空间占用分析**：支持以可视化矩形树图（Treemap）分析任意目录的体积分布，快速定位大文件。

### 3. 独立文件引擎与生产力工具
- **可控的传输队列**：独立的复制/移动引擎，支持任务进度查看、暂停/继续、校验、限速与队列管理；冲突时默认保留双方文件，避免误覆盖。
- **中转架（Shelf）与批量处理**：支持将多个目录的文件先收集至中转架再统一复制/移动；内置支持正则表达式与模式替换的**批量重命名**，以及文件夹展平功能。
- **压缩包直读与打包**：可将 `ZIP`、`7z`、`tar`（含 `zst`/`gz`）等归档直接当作普通文件夹浏览，并支持右键快速压缩与多种解压策略。
- **废纸篓与撤销/重做**：维护独立的操作日志与撤销栈，支持快捷撤销/重做最近文件操作与废纸篓管理。

### 4. macOS 原生集成与开发者友好
- **原生生态联动**：支持 Finder 颜色标签同步、AirDrop 隔空投送、系统共享菜单、快捷图片格式转换（PNG/JPEG）、显示软件包内容、在访达中显示以及目录树侧边栏。
- **结构化右键菜单**：按**基础编辑、打开与定位、文件处理、分类与组织、共享与传输、信息与高级操作**六大逻辑分组组织，自动清理空组与多余分隔线。
- **Git 与终端联动**：支持在文件列表展示 Git 状态列，右键可直接初始化仓库、克隆仓库或一键在终端中打开当前路径。
- **可选接管访达 Dock 点击**：内置轻量后台辅助进程 `ifinder-finder-agent`（需在系统设置中授予辅助功能权限），支持点击 Dock 访达图标时自动唤起 iFinder，关闭选项即可恢复原生行为。

---

## 界面与操作指南

![iFinder 的标签页、地址栏、侧边栏与详细信息视图](docs/screenshots/browse.webp)

### 浏览、定位与整理

从「主页」可以打开快速访问目录或回到最近访问的项目。点击标签栏的 **+** 新建标签页，通过地址栏的路径层级返回上级目录，也可以按 `⌘⇧G` 输入路径直接跳转。侧边栏集中显示固定目录、iCloud 云盘和颜色标签。

**切换视图。** 点击工具栏右侧的布局菜单，在详细信息、列表、卡片、网格与列视图之间切换。详细信息视图适合比较大小与修改日期，网格适合看缩略图，列视图适合逐层浏览文件夹。同一菜单还提供隐藏项目、双栏和中转站入口。

<img src="docs/screenshots/layouts.webp" alt="布局菜单中的五种视图及双栏、中转站开关" width="420">

### 并排处理两个目录

打开左上角的布局菜单，选择「拆分窗格 → 并排」，或按 `⌥⌘D`。在一侧打开来源目录，在另一侧打开目标目录，可以边核对文件边执行复制或移动。也可以在同一菜单选择「堆叠」，让两个窗格上下排列。

![左侧为演示目录，右侧为 Reference 子目录的双栏工作区](docs/screenshots/dual.webp)

### 搜索与预览

- **搜索文件。** 在窗口右上角输入文件名。当前范围没有结果时，界面提供「扩展到全盘搜索」入口。
- **在窗口内预览。** 点击工具栏最右侧的预览按钮，再选中文件，即可在预览栏查看内容摘要、文件类型、大小和位置。
- **快速查看。** 在文件列表选中项目后可按空格触发快速预览。

![在预览栏查看示例文本文件及其属性](docs/screenshots/preview-pane.webp)

### 右键操作、归档与中转站

在文件上点击右键可打开操作菜单。「复制」和「复制项目路径」相邻，后者也可通过 `⌥⌘C` 触发。菜单会随文件类型显示可用操作，例如对 ZIP 文件提供「压缩」与「解压」。可以把来自不同目录的文件先「添加到中转站」（`⌘⇧S`），再集中处理。

<img src="docs/screenshots/context.webp" alt="ZIP 文件的右键菜单，包含复制项目路径、压缩、解压和中转站" width="330">

> 截图来自实际运行的 iFinder。文件列表使用示例数据，个人固定项目已遮盖或裁去。

---

## 仓库结构

```text
.
├── crates/
│   ├── rf-app         # 主程序 UI（ifinder）、预览助手（directlook）与交互逻辑
│   ├── rf-mac         # macOS 原生文件操作、索引、缩略图、Finder 代理与系统集成
│   ├── rf-core        # 跨模块核心数据结构、排序/分组与属性列计算
│   ├── rf-archive     # 压缩包浏览、打包与解压支持（ZIP / 7z / tar 等）
│   ├── rf-player      # 音视频播放支持
│   └── rustdecoder    # 媒体解码管线
├── docs/              # 设计文档、更新记录与说明资源
├── packaging/macos/   # Info.plist、Entitlements、应用图标与版本号配置
└── scripts/           # macOS 编译、签名与 DMG 打包脚本
```

---

## 从源码编译与打包

### 环境要求
- macOS 13.0 或更高版本
- Rust 工具链（Edition 2024，推荐使用 `rustup` 安装最新 `stable`）
- Xcode Command Line Tools

### 编译调试版

```sh
git clone https://github.com/MaoRM93/iFinder.git
cd iFinder
./scripts/build-macos.sh
open "target/iFinder Debug.app"
```

### 编译发布版

```sh
PROFILE=release ./scripts/build-macos.sh
# 输出路径：target/release/iFinder.app
```

### 打包通用二进制 DMG（需 Developer ID 与公证配置）

```sh
IFINDER_DEVELOPER_ID='Developer ID Application: Your Name (TEAMID)' \
IFINDER_NOTARY_PROFILE='your-notarytool-profile' \
./scripts/package-macos.sh
# 输出路径：dist/iFinder-<version>.dmg
```

> 注：脚本会自动递增 `packaging/macos/VERSION` 的第 4 段构建号并同步写入 `Info.plist`。若仅在本地制作非公证安装包，可参考 `scripts/build-macos.sh` 产物后使用 `hdiutil` 封装 DMG。

---

## 运行单元测试

```sh
cargo test --workspace
```

---

## 已知限制

- 废纸篓视图主要展示由 iFinder 删除的文件及日志；读取系统或其它应用移入废纸篓的项目需要授予「完全磁盘访问权限」。
- 「显示简介 / 属性」面板当前以信息查看为主，暂不支持直接修改底层权限位。
- 网络共享目录需先在系统中挂载至本地卷后，再通过 iFinder 进行浏览与操作。

---

## 致谢与开源协议

- 本项目基于 [Brysk](https://github.com/rexmont/brysk) 与 [rustyfiles](https://github.com/gelenmedya/rustyfiles)（作者：[Özer Güzel](https://github.com/gelenmedya)）构建并演进。
- Finder Dock 点击集成逻辑参考自 [finder-replace](https://github.com/mishamyrt/finder-replace)（作者：Mikhail Khrustik）。
- 本项目遵循 **MIT License**，完整授权与第三方声明见 [LICENSE](LICENSE) 与 [NOTICE](NOTICE)。
