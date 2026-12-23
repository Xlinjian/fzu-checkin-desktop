# 福大晚点名 · Windows 桌面端 v2.6.6

用于配置福州大学晚点名签到信息、手动/按计划运行 Python 签到引擎、FMAA（MuMu 模拟器）兜底与接管、查看运行日志及管理 Windows 计划任务的桌面程序。

当前版本为 **2.6.6**：桌面界面为 **Tauri 2 + WebView2**，签到与调度核心为 Rust CLI `bin/fzu-checkin.exe`，实际签到执行 `local-src/main.py`（嵌套上游 `fzu-auto-checkin-main/` 作为缺失模块回退）。

## 直接运行

- 双击 `福大晚点名.exe`（需同目录保留 `WebView2Loader.dll`），或运行 `启动桌面程序.cmd`。
- 默认窗口 820×590，可缩放；无边框方形窗口 + 单行顶栏（logo、五个标签、自动调度中、主题切换、最小化/最大化/关闭）。
- 默认设置 `silent_start=true` 时启动后隐藏到系统托盘；左键托盘图标打开主界面，右键菜单可打开/退出。关闭窗口时按 `minimize_to_tray` 设置隐藏到托盘或退出。

## 界面与功能

- **概览**：北京时间/日期、今日状态、立即签到、结果推送；右侧今晚任务（定时签到、失败时兜底、结果推送、假期免签），点击可跳转设置。
- **配置**：左侧二级导航（账号 / 签到位置 / 签到时间 / 假期免签 / 结果推送 / YAML 编辑器）。
  - 普通表单可逐字段编辑：Token、学号、密码、手机号、坐标/上报地点/位置抖动、备选位置增删、窗口时间、签到时刻增删、时间抖动/提前等待/迟到容忍、假期开关/区间增删、推送开关/类型/凭据；支持「自动获取 Token」（含短信验证弹窗）、「高德选点」、SSO 登录/登录回调/晚点名页面链接、「获取校历寒暑假」并勾选添加。
  - YAML 编辑器：默认遮盖敏感值 `"••••"`，`显示原值/隐藏敏感值`、`A−/100%/A+` 缩放、可编辑可拖拽高度；保存/恢复备份。
  - 表单与 YAML 都修改时保存会询问保存哪一边；写前备份到 `backups/config.previous.yaml`，写入后 `--validate-config` 校验，失败自动还原。
- **FMAA**：左列运行模式 + 连接设置；右列智汇福大登录 + 模拟器控制 + 连接失败时；可交互保存到 `config.yaml`；「预演签到」真实启动引擎并跳到日志；「截图测试」调用 `--fmaa-probe`。
- **运行日志**：任务空闲 + 复制 / 立即签到 / 按计划运行 / 停止 / 清空；显示本次运行引擎输出与退出码；不显示日志文件列表；清空会删除 `logs/*.log`。
- **关于**：顶部“福大晚点名”“Windows 计划任务”等高卡片；左侧程序设置分组竖排；右侧版本状态/检查更新（`--check-updates` / `--update`）与更新时保留的文件。
- **流畅度与图标（v2.6.5）**：所有耗时后端命令（检查更新、获取校历、签到、FMAA 测试、计划任务/配置保存等）改为线程池异步执行，不再阻塞窗口消息循环；运行日志轮询只在内容变化时传输/重绘；图标改为内联 SVG、logo 内嵌到页面，不再依赖运行时资源加载。
- **配置页导航（v2.6.6）**：点击概览卡片或配置页左侧导航直接定位到对应分区（不做平滑滚动动画），scroll-spy 在程序跳转期间锁定，导航高亮不再逐个闪烁。
- **自动保存（v2.6.6）**：FMAA 页所有开关/模式/登录选项点击后立即自动写回 `config.yaml`，输入框停止输入约 0.65 秒后自动保存（失焦立即保存），页面不再有「保存配置」按钮；程序设置继续自动保存。自动保存成功不再弹「已保存」提示，仅在有错误时提示；FMAA 工具栏显示轻量状态文字。
- **托盘图标（v2.6.6）**：托盘使用内嵌的 32×32 RGBA 图标（`icons/tray.png`）显式设置，不再依赖 exe 图标资源 ID；窗口/任务栏图标用内嵌 512×512 图标。Windows 11 默认把新注册的托盘图标放进任务栏右下角 `^` 溢出区，可在其中看到图钉图标，拖到任务栏即可常显。
- **轻量化（v2.6.6）**：静默启动（仅托盘）时不创建 WebView2 窗口，首次从托盘打开时才按需创建；窗口隐藏到托盘后回收本进程与 WebView2 子进程工作集；WebView2 增加轻量化参数（禁用翻译/后台联网/组件更新/扩展/崩溃报告等，限制 V8 旧生代 64MB）；空闲时完全停止签到状态轮询；隐藏时暂停时钟刷新。

## 程序设置（均已生效）

- 静默启动（仅显示托盘图标）：启动时隐藏主窗口到托盘
- 关闭窗口时最小化到托盘：关闭按钮隐藏窗口，托盘菜单退出才结束进程
- 最小化到托盘时显示提示：隐藏时更新托盘提示；需先开启「关闭窗口时最小化到托盘」，否则该项禁用并自动关闭
- 退出前确认：关闭/托盘退出前弹出确认框（`minimize_to_tray` 开启时关闭按钮仅隐藏，退出由托盘菜单触发确认）
- 开机自启：切换时实际写入/删除 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\FzuAutoCheckin`，命令为 `bin\fzu-checkin.exe --silent`
- 限时开机自启（18:00–23:00）：由 `--silent` 常驻调度读取该设置执行；需先开启「开机自启」，否则该项禁用并自动关闭
- 启动时检查更新：启动后自动调用 `--check-updates`
- 打开窗口时显示：启动后跳转到所选页面
- 签到完成后的动作：决定从本界面发起的签到成功后是否自动关闭本程序（`never` 不自动关闭；`auto` 仅「按计划运行」后；`always`「立即签到」和「按计划运行」后都关闭；预演不触发；Windows 计划任务在后台独立运行，不受此项影响）
- 签到成功后关机（仅 Windows 计划任务）：由计划任务入口 `--checkin-once` 处理；签到成功后弹出 120 秒倒计时提示，可点「取消关机」/关闭窗口中止，倒计时结束或点「立即关机」才执行关机
- 界面主题：浅色/深色切换并保存
- 窗口透明度：保存并实时对窗口应用分层透明度（0.4–1.0）

## 运行能力

- 立即签到 / 按计划运行 / FMAA 预演：`bin/fzu-checkin.exe --engine-main config.yaml`（`CHECKIN_FORCE=1` / 无强制 / `FZU_FMAA_PREVIEW=1`），后台读取输出、轮询运行状态；停止使用 `taskkill /T /F`。
- 计划任务：当前动作是 `"bin\fzu-checkin.exe" --checkin-once --force`，不依赖 GUI exe。
- 其他：检查/下载更新、计划任务安装/移除、开机自启、Token 登录（含短信）、校历寒暑假、高德选点、FMAA 探针、配置/偏好保存均已接通。

## 文件夹结构（根目录按类型收纳）

```
福大晚点名/
├─ 福大晚点名.exe            # 桌面程序（Tauri 2 新界面，默认入口）
├─ WebView2Loader.dll        # 必须与主程序同目录
├─ 启动桌面程序.cmd
├─ config.yaml / config.example.yaml
├─ .fzu-desktop-settings.json
├─ README.md / .gitignore
├─ bin/
│  └─ fzu-checkin.exe        # Rust CLI / 签到与调度核心
├─ core/                     # CLI 源码与构建配置
│  ├─ src/ Cargo.toml Cargo.lock .cargo/ LICENSE
├─ ui/                       # Tauri 界面源码
│  ├─ web/ src-tauri/ vendor/ README.md
├─ fzu-auto-checkin-main/    # 嵌套上游签到引擎（首次启动按需下载，不进入仓库）
├─ local-src/                # 本地覆盖层
├─ backups/ data/ logs/      # 运行数据（logs 默认空）
```

## 构建

- CLI：`cd core; cargo build --release --offline --bin fzu-checkin`，产物复制到 `bin/fzu-checkin.exe`。
- 界面：`ui/` 为 Tauri 2 工程；本机 GNU 工具链无 `windres`，使用 `ui/vendor/tauri-build` 跳过资源编译，构建后用 `rcedit` 嵌入 `ui/src-tauri/app.manifest` 与图标；标准 MSVC 环境可移除 `[patch.crates-io]`/vendor 后直接用 Tauri CLI 构建。详见 `ui/README.md`。

## 说明

- 上游项目：<https://github.com/Mahiroa/fzu-auto-checkin>
- config.yaml、偏好、backups/data/logs 为运行数据，请勿公开分享。
- GitHub 仓库与 Release：最新版本 **v2.6.6**（仓库只包含桌面端源码、运行必需文件、示例配置与可执行文件，不含 fzu-auto-checkin-main、config.yaml、备份/日志/偏好数据）。
