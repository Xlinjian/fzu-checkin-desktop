# 福大晚点名 · 新桌面界面（Tauri 2 + WebView2）

`ui/` 是福大晚点名 v2.6.7 的桌面界面源码。构建产物为项目根目录的 `福大晚点名.exe`，与根目录 `WebView2Loader.dll` 配套运行；后端调用 `bin\fzu-checkin.exe` 完成真实签到、配置校验、计划任务与更新检查。

## 目录

```
ui/
├─ web/
│  ├─ index.html   # 单行顶栏（导航+状态+主题+窗口控制）与五个页面
│  ├─ app.css      # 深/浅色主题、卡片布局
│  ├─ app.js       # 页面渲染、交互、轮询运行状态
│  └─ assets/logo.png
├─ src-tauri/
│  ├─ Cargo.toml / tauri.conf.json   # 版本 2.6.7；窗口 820×590；无边框方形
│  ├─ src/main.rs                    # 后端命令（见下）
│  ├─ capabilities/default.json
│  ├─ app.manifest / build.rs / icons/
└─ vendor/tauri-build/               # 本机 GNU 工具链构建适配
```

## 后端命令

- `get_state`：读取真实 config.yaml、偏好 JSON、日志元数据、桌面/项目版本与 CLI 版本
- `save_config_yaml(raw_text, masked)` / `restore_config_backup`：YAML 编辑器保存/恢复（遮盖 `"••••"` 还原、备份、校验、失败回滚）
- `save_fmaa(draft)`：写回 FMAA 字段（备份/校验/回滚）
- `save_preferences(patch)`：写入 `.fzu-desktop-settings.json` 白名单字段；`autostart` 同步写/删 Run 注册表，`window_opacity` 实时应用窗口分层透明度
- `start_checkin(mode)` / `stop_checkin` / `get_run_state`：启动 `fzu-checkin.exe --engine-main config.yaml`（now/preview/planned），读取 stdout/stderr 到内存日志，停止终结进程树
- `clear_logs`：删除 `logs/*.log` 并清空内存日志
- `install_tasks` / `remove_tasks` / `check_updates` / `open_project`：调用 CLI 或系统打开项目地址
- `save_config_form` / `open_url`：普通表单保存；打开配置中的学校网址或高德选点
- `start_token_login` / `get_token_state` / `submit_token_code` / `cancel_token_login`：交互式 `--sms-login` 获取 token（含短信验证码弹窗）
- `fetch_calendar` / `apply_calendar_ranges`：获取校历寒暑假并合并进 `vacation.skip_ranges`
- `fmaa_test`：调用 `fzu-checkin.exe --fmaa-probe`；`apply_updates`：调用 `--update`
- `read_log` / `run_validate`：保留的只读辅助命令

## 托盘与窗口设置

- 启动时读取 `silent_start` 决定是否隐藏到托盘；`minimize_to_tray` 控制关闭按钮隐藏还是退出；`tray_notifications` 在隐藏时更新托盘提示；`confirm_exit` 在退出前弹确认；`check_updates_on_start` 启动后自动检查更新；`startup_page` 决定初始页面；`quit_after_checkin` 控制签到成功后自动退出；`window_opacity` 使用 Win32 `WS_EX_LAYERED` 实时应用透明度。
- 系统托盘：左键显示主窗口；右键菜单「打开主界面 / 退出」；由 Tauri `tray-icon` feature 提供。

## 界面要点

- 顶栏单行：logo 图标（无品牌文字）+ 五个标签 + 自动调度中 + 主题切换 + 窗口控制；`#titlebar` 为拖动/双击最大化区域，移除旧 `titlebar` 行。
- 外框方形、1px 实线边框，底部状态栏也有底边线。
- 配置：左侧二级导航（「高级」下先是 Windows 计划任务，再是 YAML 编辑器），普通表单可编辑（20 个字段、备选位置/签到时刻/假期区间增删、自动获取 Token + 短信弹窗、高德选点、校历寒暑假获取并添加）；Windows 计划任务显示当前计划时间并提供安装 / 更新与移除；YAML 编辑器可编辑/保存/恢复，遮蔽/显示原值、缩放、拖拽高度。
- FMAA：左列运行模式 + 连接设置；右列智汇福大登录 + 模拟器控制 + 连接失败时；模式、登录、自动检测、失败恢复、模拟器控制与字段可交互并保存。
- 关于：两列布局；左列自上而下为“福大晚点名”版本信息与项目主页、版本状态/检查更新、更新时保留的文件；右列为程序设置竖排分组。
- 运行日志：单一日志区、原版工具栏（复制/立即签到/按计划运行/停止/清空），不显示文件列表；清空同时删除 logs/*.log。

## 构建（本机环境）

本机 `x86_64-pc-windows-gnu` 无 `windres`，`vendor/tauri-build` 跳过了资源编译，`Cargo.toml` 通过 `[patch.crates-io]` 使用它。构建后需用 `rcedit` 嵌入 `src-tauri/app.manifest` 与 `icons/icon.ico`；否则程序会以 `0xC0000139` 退出。标准 MSVC + Windows SDK 环境可删除 `[patch.crates-io]`/`vendor` 直接用 Tauri CLI 构建。

本机构建时将 `ui/` 复制到工作区 `fzu-publish/route-b-src`，用独立 `CARGO_TARGET_DIR=E:\deepseek harness-data\Developer\fzu-publish\route-b-build` 编译，然后复制回根目录。源码内不再保留构建产物。

