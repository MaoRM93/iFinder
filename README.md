<p align="center">
<img width="128" height="128" alt="000000" src="https://github.com/user-attachments/assets/9c34ed4d-a386-4777-864e-f8feb3f4e107" />
</p>

<h1 align="center">iFinder</h1>

<p align="center">
  在 Mac 上用熟悉的 Windows 文件资源管理器方式管理文件。<br>
  内置 MacEverything 搜索，按 <kbd>⌥</kbd> + <kbd>空格</kbd> 就能呼出搜索框。
</p>

![iFinder 的标签页、地址栏、侧边栏与详细信息视图](docs/screenshots/browse.webp)

<p align="center">
  <img src="https://img.shields.io/badge/Platform-macOS%2013.0%2B-black?logo=apple" alt="macOS 13.0+">
  <img src="https://img.shields.io/badge/Written%20in-Rust%202024-orange?logo=rust" alt="Rust 2024">
  <img src="https://img.shields.io/badge/Version-101.0.0.105-blue" alt="Version 101.0.0.105">
  <img src="https://img.shields.io/badge/License-MIT-green" alt="MIT License">
</p>

---

需要一边看来源目录、一边整理目标目录时，可以在 iFinder 里直接拆成双栏。常用文件夹能固定在侧边栏，文件列表可以按类型、日期或标签分组，复制和移动也能放进队列。这些功能补上了访达（Finder）在批量整理文件和跨目录操作上的一些不足。

## 界面与操作指南

### 浏览、定位与整理

从「主页」可以打开快速访问目录或回到最近访问的项目。点击标签栏的 **+** 新建标签页，通过地址栏的路径层级返回上级目录，也可以按 `⌘⇧G` 输入路径直接跳转。侧边栏集中显示固定目录、iCloud 云盘和颜色标签。

**切换视图。** 点击工具栏右侧的布局菜单，在详细信息、列表、卡片、网格与列视图之间切换。详细信息视图适合比较大小与修改日期，网格适合看缩略图，列视图适合逐层浏览文件夹。同一菜单还提供隐藏项目、双栏和中转站入口。

<img src="docs/screenshots/layouts.webp" alt="布局菜单中的五种视图及双栏、中转站开关" width="420">

### 并排处理两个目录

打开左上角的布局菜单，选择「拆分窗格 → 并排」，或按 `⌥⌘D`。在一侧打开来源目录，在另一侧打开目标目录，可以边核对文件边执行复制或移动。也可以在同一菜单选择「堆叠」，让两个窗格上下排列。

![左侧为演示目录，右侧为 Reference 子目录的双栏工作区](docs/screenshots/dual.webp)

### 搜索与预览

iFinder 内置 MacEverything 的本地索引，用来快速查找文件。按默认快捷键 `⌥Space` 可在其他 App 中呼出浮动搜索框，选中结果就能在 iFinder 里打开或定位。快捷键可在设置里修改。

- **搜当前目录。** 在窗口右上角输入文件名。找不到时，可以点「扩展到全盘搜索」。
- **在窗口内预览。** 点击工具栏最右侧的预览按钮，再选中文件，即可在预览栏查看内容摘要、文件类型、大小和位置。
- **快速查看。** 在文件列表选中项目后可按空格触发快速预览。

![在预览栏查看示例文本文件及其属性](docs/screenshots/preview-pane.webp)

### 右键操作、归档与中转站

在文件上点击右键可打开操作菜单。「复制」和「复制项目路径」相邻，后者也可通过 `⌥⌘C` 触发。菜单会随文件类型显示可用操作，例如对 ZIP 文件提供「压缩」与「解压」。可以把来自不同目录的文件先「添加到中转站」（`⌘⇧S`），再集中处理。

<img src="docs/screenshots/context.webp" alt="ZIP 文件的右键菜单，包含复制项目路径、压缩、解压和中转站" width="330">

> 截图来自实际运行的 iFinder。文件列表使用示例数据，个人固定项目已遮盖或裁去。

---

## 更多功能

- **文件传输** — 复制或移动时，可以查看队列、暂停和继续任务，也可以限速或校验文件。遇到同名冲突时默认保留两份。
- **批量整理** — 支持正则替换式批量重命名、文件夹展平，以及最近文件操作的撤销和重做。常用目录可以设置 `@别名`，工作区可以保存和恢复。
- **压缩包与磁盘分析** — 可以浏览 ZIP、7z 和 tar 等归档，也可以用矩形树图查看大文件和目录占用了多少空间。
- **搜索与预览** — 文件名索引通过 macOS 文件系统事件增量更新，可以排除指定目录，也支持查找应用和浏览器书签。DirectLook 支持图片、音视频、PDF、文本等常见格式。
- **macOS 集成** — 支持访达颜色标签、AirDrop、系统共享和显示软件包内容。也可选择点击 Dock 中的访达图标时打开 iFinder，此功能需要辅助功能权限。
- **Git 与终端** — 文件列表可以显示 Git 状态，右键菜单可以打开当前目录的终端，也可以初始化或克隆仓库。

## 仓库结构

iFinder 基于 Rust 和 GPUI 构建，项目来源见文末致谢。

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
