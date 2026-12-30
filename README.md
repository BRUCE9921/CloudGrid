# 云格桌面 4.0 · CloudGrid

Windows 11 桌面九宫格和 Smooth Dock 融合版。桌面显示两列四行应用卡片，Dock 负责固定应用、切换窗口和系统状态。两者共用一个主程序，另有同名恢复助手。

## 在 Windows 上构建

需要 Rust 1.90 或更高版本、Cargo 和 Windows 编译工具链。推荐 Rust MSVC 工具链、Visual Studio C++ 生成工具及 Windows SDK。使用 GNU 工具链时需要 MinGW 的 gcc 和 windres。

在仓库根目录打开 PowerShell：

~~~powershell
.\build.ps1
.\dist\CloudGrid.exe
~~~

脚本会在 `dist` 下生成便携版。首次构建时从 `defaults` 初始化布局和中文设置。后续构建只替换程序，保留已有配置，请先退出正在运行的便携版。移动时请保留整个 `dist` 目录。

## 使用

- 首次运行会读取个人和公共桌面，将未分组的入口放入「待整理」。拖动图标可排序或移动到其他组，原文件留在桌面。
- 单击图标启动；单击组名或「+N」展开。右键组名调整尺寸、色彩和透明度。右键 Dock 应用可添加到九宫格。
- 再次打开程序进入设置，可分别开关九宫格、Dock、替换任务栏及登录启动。
- 默认启用任务栏替换。按 **Ctrl + Alt + Shift + R** 或右键组名选择「退出并恢复 Windows」。也可执行 `.\dist\CloudGrid.exe --restore`。
- 个人分组存放在 `dist/layout.json`，Dock 设置存放在 `dist/Smooth/Data/config.toml`。运行目录已被 Git 忽略。

## 开发与许可

~~~powershell
.\build.ps1 -Fast
cargo test --locked --profile fast -p smooth-shell
~~~

九宫格实现在 [grid.rs](crates/shell/src/grid.rs)，Dock 绘制在 [bar.rs](crates/shell/src/views/bar.rs)。本版基于 [Smooth 0.7.0](https://github.com/fursonek/smooth) 定制，保留上游署名和 [GPL-3.0 许可](LICENSE)。部分组件另附 MIT 和 Apache 2.0 许可。上游功能与安装方式见 [原始说明](README.upstream.md)，本版以本页为准。
