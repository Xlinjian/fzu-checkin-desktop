"""MuMu 12 上的智汇福大任务。连接沿用 MAA 的 ADB 思路，页面识别使用安卓控件树。"""
from __future__ import annotations

import contextlib
import datetime as dt
import json
import os
import re
import shlex
import shutil
import struct
import subprocess
import time
import xml.etree.ElementTree as ET
from pathlib import Path


PACKAGE = "cn.edu.fzu.fdxypa"
ACTIVITY = PACKAGE + "/cn.edu.fzu.fdxy_app.MainActivity"
MUMU_FOLDER = "MuMu Player 12"
ADDRESS_RE = re.compile(r"[A-Za-z0-9._-]+:\d{1,5}")
BOOT_TIMEOUT = 120
NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)
DETACHED_PROCESS = getattr(subprocess, "DETACHED_PROCESS", 0x00000008)
CREATE_NEW_PROCESS_GROUP = getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0x00000200)
MANAGER_TITLE = "MuMu模拟器"


class FmaaError(RuntimeError):
    pass


def log(message):
    print("[FMAA]", message, flush=True)


def command(*args, stdin=None, timeout=12):
    try:
        result = subprocess.run(
            args, input=stdin, capture_output=True, timeout=timeout, creationflags=NO_WINDOW,
        )
    except (OSError, subprocess.TimeoutExpired):
        raise FmaaError(f"{Path(args[0]).name} 无法启动或响应超时，请检查 MuMu 和 ADB 设置。") from None
    if result.returncode:
        detail = result.stderr.decode("utf-8", "replace").strip().splitlines()
        raise FmaaError(f"{Path(args[0]).name} 执行失败：{detail[0][:120] if detail else '未知错误'}")
    return result.stdout.decode("utf-8", "replace").strip()


def clean_path(value):
    return str(value or "").strip().strip('"')


def valid_address(value):
    """连接地址必须是 主机:端口，且端口在 1–65535 之间。"""
    match = ADDRESS_RE.fullmatch(str(value or "").strip())
    return bool(match) and 0 < int(match.group().rsplit(":", 1)[1]) < 65536


def address_of(info):
    """从 MuMuManager 的实例信息里取 ADB 连接地址；没有开放端口时返回 None。"""
    if not isinstance(info, dict):
        return None
    port = info.get("adb_port")
    if isinstance(port, bool) or not isinstance(port, (int, str)):
        return None
    try:
        port = int(port)
    except ValueError:
        return None
    if not 0 < port < 65536:
        return None
    return f"{info.get('adb_host_ip') or '127.0.0.1'}:{port}"


def _registry_mumu_dirs():
    if os.name != "nt":
        return []
    import winreg

    found = []
    for root in (winreg.HKEY_LOCAL_MACHINE, winreg.HKEY_CURRENT_USER):
        for subkey in (
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        ):
            try:
                with winreg.OpenKey(root, subkey) as key:
                    for index in range(winreg.QueryInfoKey(key)[0]):
                        try:
                            with winreg.OpenKey(key, winreg.EnumKey(key, index)) as item:
                                name = str(winreg.QueryValueEx(item, "DisplayName")[0])
                                if "mumu" in name.lower():
                                    found.append(str(winreg.QueryValueEx(item, "InstallLocation")[0]))
                        except OSError:
                            continue
            except OSError:
                continue
    return found


def find_mumu_dir(configured=""):
    """依次按配置、卸载信息、常见安装位置查找 MuMu 目录。"""
    candidates = [clean_path(configured), *_registry_mumu_dirs()]
    for base in (os.environ.get("ProgramFiles"), os.environ.get("ProgramFiles(x86)")):
        if base:
            candidates.append(str(Path(base) / "Netease" / MUMU_FOLDER))
    candidates.extend(f"{drive}:\\Program Files\\Netease\\{MUMU_FOLDER}" for drive in "CDEFG")
    for candidate in candidates:
        if candidate and (Path(candidate) / "nx_main" / "MuMuManager.exe").is_file():
            return Path(candidate)
    return None


def resolve_adb(mumu_dir, configured=""):
    """配置了 ADB 路径就原样使用，否则用 MuMu 自带的，再退到 PATH 里的 adb。"""
    if clean_path(configured):
        return Path(clean_path(configured))
    if mumu_dir is not None:
        bundled = mumu_dir / "nx_main" / "adb.exe"
        if bundled.is_file():
            return bundled
    found = shutil.which("adb")
    return Path(found) if found else None


@contextlib.contextmanager
def instance_lock(index, wait=0.0):
    """同一实例同时只允许一个 FMAA 任务；进程退出时由系统释放。"""
    if os.name != "nt":
        yield
        return
    import ctypes
    from ctypes import wintypes

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.CreateMutexW.restype = wintypes.HANDLE
    kernel.CreateMutexW.argtypes = [wintypes.LPVOID, wintypes.BOOL, wintypes.LPCWSTR]
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    name = rf"Local\FZU.FMAA.MuMu.{int(index)}"
    deadline = time.monotonic() + wait
    while True:
        handle = kernel.CreateMutexW(None, False, name)
        if not handle:
            raise FmaaError("无法锁定 MuMu 实例。")
        if ctypes.get_last_error() != 183:
            break
        kernel.CloseHandle(handle)
        if time.monotonic() >= deadline:
            raise FmaaError("该模拟器已有 FMAA 任务正在运行。")
        time.sleep(0.5)
    try:
        yield
    finally:
        kernel.CloseHandle(handle)


class Device:
    def __init__(self, settings):
        self.settings = settings
        self.index = str(settings.get("instance", 1)).strip()
        if not re.fullmatch(r"[0-9]{1,4}", self.index):
            raise FmaaError("请填写正确的 MuMu 实例编号。")
        self.auto_detect = bool(settings.get("auto_detect", True))
        self.address = str(settings.get("address") or "").strip()
        if not self.auto_detect and not valid_address(self.address):
            raise FmaaError("请填写正确的连接地址，例如 127.0.0.1:16416。")
        self.mumu_dir = find_mumu_dir(settings.get("mumu_path"))
        if clean_path(settings.get("mumu_path")) and self.mumu_dir is None:
            raise FmaaError("MuMu 安装路径无效，请选择包含 nx_main 的安装目录。")
        self.manager = self.mumu_dir / "nx_main" / "MuMuManager.exe" if self.mumu_dir else None
        self.nx_main = self.mumu_dir / "nx_main" / "MuMuNxMain.exe" if self.mumu_dir else None
        self.adb = resolve_adb(self.mumu_dir, settings.get("adb_path"))
        self.serial = None if self.auto_detect else self.address
        # 本次运行是否在启动阶段就隐藏了新开的 MuMu 窗口（供 run() 恢复/关闭时判断）。
        self.hidden_during_run = False

    def instances(self):
        """返回 MuMuManager 报告的全部实例，按实例编号排序。"""
        if self.manager is None:
            return {}
        try:
            data = json.loads(command(self.manager, "info", "-v", "all"))
        except (FmaaError, ValueError):
            return {}
        if not isinstance(data, dict):
            return {}
        found = {
            str(key): value for key, value in data.items()
            if isinstance(value, dict) and "index" in value
        }
        return dict(sorted(found.items(), key=lambda item: int(item[0]) if item[0].isdigit() else 0))

    def instance(self):
        return self.instances().get(self.index)

    def detected_addresses(self):
        return [address for address in map(address_of, self.instances().values()) if address]

    def resolve_address(self):
        """自动检测时优先用所选实例，其次用唯一在运行的实例。"""
        if not self.auto_detect:
            return self.address
        if self.manager is None:
            raise FmaaError("未找到 MuMu 安装目录，请填写 MuMu 安装路径。")
        running = {
            index: info for index, info in self.instances().items() if info.get("is_android_started")
        }
        chosen = running.get(self.index)
        if chosen is None and len(running) == 1:
            chosen = next(iter(running.values()))
        if chosen is None:
            if running:
                raise FmaaError("有多个 MuMu 实例正在运行，请在 FMAA 页填写实例编号。")
            return None
        address = address_of(chosen)
        if address is None:
            raise FmaaError("MuMu 未开放 ADB 端口，请在模拟器设置中开启本地 ADB 调试。")
        return address

    def ready(self):
        if not self.serial:
            return False
        try:
            command(self.adb, "connect", self.serial, timeout=8)
            return self.shell("getprop", "sys.boot_completed", timeout=8) == "1"
        except FmaaError:
            return False

    def restart_server(self):
        with contextlib.suppress(FmaaError):
            command(self.adb, "kill-server", timeout=15)
        command(self.adb, "start-server", timeout=30)

    def restart_process(self):
        killer = ["taskkill", "/F", "/IM", "adb.exe"] if os.name == "nt" else ["pkill", "-f", "adb"]
        with contextlib.suppress(OSError, subprocess.TimeoutExpired):
            subprocess.run(killer, capture_output=True, timeout=15, creationflags=NO_WINDOW)
        command(self.adb, "start-server", timeout=30)

    def _process_running(self, image):
        if os.name != "nt":
            return False
        try:
            result = subprocess.run(
                ["tasklist", "/FI", f"IMAGENAME eq {image}", "/FO", "CSV", "/NH"],
                capture_output=True, timeout=10, creationflags=NO_WINDOW,
            )
        except (OSError, subprocess.TimeoutExpired):
            return False
        return image.lower() in result.stdout.decode("gbk", "replace").lower()

    def nx_main_running(self):
        return self._process_running("MuMuNxMain.exe")

    def manager_visible(self):
        """MuMu 管理器主窗口（标题 MuMu模拟器）当前是否可见。"""
        if os.name != "nt":
            return False
        try:
            import ctypes
            from ctypes import wintypes
            user32 = ctypes.windll.user32
        except (AttributeError, OSError):
            return False
        found = [False]
        callback = ctypes.WINFUNCTYPE(ctypes.c_bool, wintypes.HWND, wintypes.LPARAM)

        def visit(hwnd, _):
            if user32.IsWindowVisible(hwnd):
                length = user32.GetWindowTextLengthW(hwnd)
                if length > 0:
                    buffer = ctypes.create_unicode_buffer(length + 1)
                    user32.GetWindowTextW(hwnd, buffer, length + 1)
                    if buffer.value.strip() == MANAGER_TITLE:
                        found[0] = True
                        return False
            return True

        with contextlib.suppress(Exception):
            user32.EnumWindows(callback(visit), 0)
        return found[0]

    def other_instances_running(self):
        return any(
            str(key) != self.index and bool(info.get("is_process_started"))
            for key, info in self.instances().items()
        )

    def close_resident_main(self):
        """结束隐藏常驻的 MuMuNxMain（常驻后不会再响应新的启动请求）。"""
        if os.name != "nt" or not self.nx_main_running():
            return
        with contextlib.suppress(OSError, subprocess.TimeoutExpired):
            subprocess.run(
                ["taskkill", "/F", "/IM", "MuMuNxMain.exe"],
                capture_output=True, timeout=15, creationflags=NO_WINDOW,
            )
        for _ in range(15):
            if not self.nx_main_running():
                return
            time.sleep(0.3)

    def is_open(self):
        """所选 MuMu 实例在本次运行前是否已经打开（用于忽略最小化/关闭设置）。"""
        info = self.instance() or {}
        return bool(info.get("is_android_started") or info.get("is_process_started"))

    def launch(self, *, minimize=False):
        """启动所选实例并等待安卓就绪，返回是否已能连接。

        参照 MAA：直接以 `MuMuNxMain.exe -v <实例> --engine_series=<版本> --start-hidden`
        启动，只显示所选实例窗口，不弹出管理器主窗口；绝不使用 `MuMuManager control launch`
        去碰已常驻的隐藏主程序（实测会吞掉启动请求或拉起错误实例）。
        """
        if self.mumu_dir is None:
            raise FmaaError("未找到 MuMu 安装目录，无法启动模拟器。")
        info = self.instance()
        if info is None:
            raise FmaaError(f"找不到 MuMu 实例 {self.index}。")
        if info.get("is_android_started") and address_of(info):
            return False
        if not info.get("is_process_started"):
            if self.manager_visible() or self.other_instances_running():
                if self.manager is None:
                    raise FmaaError("未找到 MuMuManager.exe，无法启动模拟器。")
                log(f"启动 MuMu 实例 {self.index}")
                command(self.manager, "control", "-v", self.index, "launch", timeout=30)
            elif self.nx_main is not None and self.nx_main.is_file():
                self.close_resident_main()
                series = str(info.get("android_version") or "15.0").strip() or "15.0"
                log(f"启动 MuMu 实例 {self.index}")
                flags = (DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP) if os.name == "nt" else 0
                try:
                    subprocess.Popen(
                        [str(self.nx_main), "-v", self.index,
                         f"--engine_series={series}", "--start-hidden"],
                        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL, creationflags=flags, close_fds=True,
                    )
                except OSError:
                    raise FmaaError("无法启动 MuMu 模拟器，请检查 MuMu 安装路径。") from None
            elif self.manager is not None:
                log(f"启动 MuMu 实例 {self.index}")
                command(self.manager, "control", "-v", self.index, "launch", timeout=30)
            else:
                raise FmaaError("未找到 MuMu 主程序，请检查 MuMu 安装路径。")
        deadline = time.monotonic() + BOOT_TIMEOUT
        # 若启用了「签到过程中最小化」且实例是本次新启动的，实例窗口一出现就隐藏，
        # 不要等安卓完全启动、打开智汇福大之后才最小化（否则启动阶段会占住前台）。
        pending_minimize = bool(minimize)
        while time.monotonic() < deadline:
            info = self.instance() or {}
            if pending_minimize and info.get("is_process_started"):
                try:
                    self.hide_window()
                    self.hidden_during_run = True
                    pending_minimize = False
                    log("已在启动阶段最小化 MuMu 窗口")
                except FmaaError:
                    pass
            address = address_of(info)
            if info.get("is_android_started") and address:
                if self.auto_detect:
                    self.serial = address
                elif address != self.address:
                    raise FmaaError(
                        f"连接地址 {self.address} 与实例 {self.index} 的实际地址 {address} 不一致。"
                    )
                if self.ready():
                    if pending_minimize:
                        try:
                            self.hide_window()
                            self.hidden_during_run = True
                            log("已在启动阶段最小化 MuMu 窗口")
                        except FmaaError:
                            pass
                    return True
            time.sleep(1.5)
        raise FmaaError("等待安卓启动超时，请确认 MuMu 已开启本地 ADB 调试。")

    def ensure_connected(self, *, minimize=False):
        if self.adb is None or not self.adb.is_file():
            raise FmaaError("未找到 adb.exe，请填写正确的 ADB 路径。")
        if self.serial is None:
            self.serial = self.resolve_address()
        if self.serial and self.ready():
            return
        if self.settings.get("launch_on_failure", True) and self.launch(minimize=minimize):
            return
        if not self.serial:
            raise FmaaError("未检测到运行中的 MuMu 实例，请启动模拟器或开启失败时启动模拟器。")
        if self.settings.get("restart_adb_server", True):
            log("重启 ADB Server 后重试连接")
            self.restart_server()
            if self.ready():
                return
        if self.settings.get("restart_adb_process", False):
            log("关闭并重启 ADB 进程后重试连接")
            self.restart_process()
            if self.ready():
                return
        raise FmaaError(f"无法连接 MuMu（{self.serial}），请检查连接设置。")

    def launch_app_activity(self, wait=False):
        args = ["am", "start"]
        if wait:
            args.append("-W")
        args += ["-a", "android.intent.action.MAIN", "-c",
                 "android.intent.category.LAUNCHER", "-n", ACTIVITY]
        self.shell(*args, timeout=25)

    def start(self, *, minimize=False):
        self.ensure_connected(minimize=minimize)
        log(f"已连接 {self.serial}，打开智汇福大")
        installed = False
        last_error = None
        for _ in range(3):
            try:
                installed = self.shell("pm", "path", PACKAGE).startswith("package:")
                break
            except FmaaError as exc:
                last_error = exc
                time.sleep(1)
        if not installed:
            if last_error is not None:
                raise last_error
            raise FmaaError("请在所选实例安装智汇福大。")
        # 模拟器刚开机时系统桌面可能晚一步覆盖到前台：启动后确认智汇福大确实在前台，
        # 未生效就重新拉起，避免后续抓控件树一直抓到桌面。
        deadline = time.monotonic() + 40
        for attempt in range(10):
            if time.monotonic() >= deadline:
                break
            if attempt:
                time.sleep(1.0)
            try:
                self.launch_app_activity(wait=True)
            except FmaaError as exc:
                last_error = exc
            time.sleep(.8)
            try:
                self.screen(tries=1, recover=False)
                return
            except FmaaError as exc:
                last_error = exc
        if last_error is not None:
            raise last_error
        raise FmaaError("请将智汇福大置于前台，并在模拟器内处理权限提示。")

    def shell(self, *args, **kwargs):
        return command(self.adb, "-s", self.serial, "shell", *args, **kwargs)

    def screenshot(self):
        """截一张图，返回耗时（毫秒）和分辨率。"""
        started = time.perf_counter()
        try:
            result = subprocess.run(
                [str(self.adb), "-s", self.serial, "exec-out", "screencap", "-p"],
                capture_output=True, timeout=30, creationflags=NO_WINDOW,
            )
        except (OSError, subprocess.TimeoutExpired):
            raise FmaaError("截图超时，请确认模拟器画面已点亮。") from None
        elapsed = (time.perf_counter() - started) * 1000
        if result.returncode or len(result.stdout) < 24 or not result.stdout.startswith(b"\x89PNG\r\n\x1a\n"):
            raise FmaaError("截图失败，请确认模拟器画面已点亮。")
        return elapsed, struct.unpack(">II", result.stdout[16:24])

    def _dump_to_file(self):
        remote = "/sdcard/fzu_ui_dump.xml"
        with contextlib.suppress(FmaaError):
            self.shell("rm", "-f", remote, timeout=8)
        self.shell("uiautomator", "dump", remote, timeout=20)
        return self.shell("cat", remote, timeout=20)

    def _dump_xml(self):
        attempts = (
            lambda: command(self.adb, "-s", self.serial, "exec-out", "uiautomator", "dump", "/dev/tty", timeout=20),
            self._dump_to_file,
        )
        for attempt in attempts:
            try:
                xml = attempt()
            except FmaaError:
                continue
            start = xml.find("<hierarchy")
            end = xml.find("</hierarchy>")
            if start < 0 or end < start:
                continue
            try:
                return ET.fromstring(xml[start:end + len("</hierarchy>")])
            except ET.ParseError:
                continue
        return None

    def _allow_permission(self, root):
        """系统定位权限弹窗：点“允许/仅在使用中允许”后继续。"""
        allowed = {"允许", "始终允许", "仅在使用中允许", "仅在使用该应用时允许", "使用时允许"}
        for node in root.iter("node"):
            label_node = (node.get("text") or node.get("content-desc") or "").strip()
            if label_node.split("\n")[0].strip() in allowed:
                left, top, right, bottom = bounds(node)
                if left < right and top < bottom:
                    with contextlib.suppress(FmaaError):
                        self.tap(((left + right) // 2, (top + bottom) // 2))
                    return True
        return False

    def screen(self, tries=5, recover=True):
        recovered = 0
        for _ in range(max(1, int(tries))):
            root = self._dump_xml()
            if root is not None:
                first = root.find("node")
                package = first.get("package", "") if first is not None else ""
                if first is not None and package == PACKAGE:
                    return Screen(root)
                if first is not None and "permission" in package.lower():
                    if self._allow_permission(root):
                        time.sleep(1.2)
                        continue
                if recover and first is not None and recovered < 3:
                    # 开机后的桌面或其他应用盖住了智汇福大：重新拉到前台再抓。
                    with contextlib.suppress(FmaaError):
                        self.launch_app_activity(wait=True)
                    recovered += 1
                    time.sleep(1.0)
                    continue
            time.sleep(1)
        raise FmaaError("请将智汇福大置于前台，并在模拟器内处理权限提示。")

    def manager_control(self, action):
        """通过 MuMuManager 控制所选实例窗口（hide_window / show_window / shutdown）。"""
        if self.manager is None:
            raise FmaaError("未找到 MuMu 安装目录，无法控制模拟器窗口。")
        command(self.manager, "control", "-v", self.index, action, timeout=15)

    def hide_window(self):
        self.manager_control("hide_window")

    def show_window(self):
        self.manager_control("show_window")

    def shutdown(self):
        self.manager_control("shutdown")
        # 隐藏启动的常驻主程序没有可见管理器窗口：实例关闭后一并清理，避免遗留后台进程。
        if os.name == "nt" and not self.manager_visible():
            if not self.other_instances_running():
                self.close_resident_main()

    def tap(self, point):
        self.shell("input", "tap", *map(str, point))

    def scroll(self, screen):
        """向下滚动页面（手指上滑，露出下方内容）。"""
        x = str(screen.width // 2)
        self.shell("input", "swipe", x, str(int(screen.height * .78)), x,
                   str(int(screen.height * .28)), "450")

    def scroll_back(self, screen):
        """向上滚动页面（手指下滑，回到上方内容）。"""
        x = str(screen.width // 2)
        self.shell("input", "swipe", x, str(int(screen.height * .28)), x,
                   str(int(screen.height * .78)), "450")

    def fill(self, index, value):
        screen = self.screen()
        field = screen.field(index)
        self.tap(screen.center(field))
        self.shell("input", "keyevent", "KEYCODE_MOVE_END")
        self.shell("input", "keyevent", *(["KEYCODE_DEL"] * 64))
        if self.screen().field(index).get("focused") != "true":
            raise FmaaError("登录输入框失去焦点，请手动登录。")
        text = shlex.quote(value.replace(" ", "%s"))
        self.shell("sh", stdin=f"input text {text}\n".encode("ascii"))


def bounds(node):
    coords = re.findall(r"-?\d+", node.get("bounds", ""))
    return tuple(map(int, coords)) if len(coords) == 4 else (0, 0, 0, 0)


def label(node):
    return (node.get("text") or node.get("content-desc") or "").strip()


class Screen:
    def __init__(self, root):
        self.nodes = [n for n in root.iter("node") if n.get("package") == PACKAGE]
        self.width, self.height = bounds(root[0])[2:]
        self.text = "\n".join(label(n) for n in self.nodes if label(n))
        self.web = next((n for n in self.nodes if n.get("class", "").endswith("WebView")), None)
        self.fields = [n for n in self.nodes if n.get("class", "").endswith("EditText")]

    def find(self, *names):
        for node in self.nodes:
            if label(node).split("\n")[0].strip() in names and node.get("enabled") == "true":
                return node
        return None

    def find_all(self, *names):
        return [n for n in self.nodes
                if label(n).split("\n")[0].strip() in names and n.get("enabled") == "true"]

    def center_or_none(self, node, *, web=False):
        try:
            return self.center(node, web=web)
        except FmaaError:
            return None

    def visible(self, node):
        left, top, right, bottom = bounds(node)
        return (left < right and top < bottom and right > 0 and bottom > 0
                and left < self.width and top < self.height and node.get("enabled") != "false")

    def find_business_tab(self):
        """底部导航栏的“业务”标签（优先带“第 N 个标签”描述或位置最靠下的节点）。"""
        candidates = []
        for node in self.nodes:
            if not self.visible(node):
                continue
            first = label(node).split("\n")[0].strip()
            desc = node.get("content-desc", "")
            if first == "业务" or ("个标签" in desc and "业务" in desc):
                candidates.append(node)
        if not candidates:
            return None
        candidates.sort(key=lambda n: ("个标签" in n.get("content-desc", ""), bounds(n)[1]))
        return candidates[-1]

    def find_sign_button(self):
        exact = {"签到", "点击签到", "立即签到", "签到打卡", "点击打卡", "打卡", "立即打卡",
                 "去签到", "开始签到", "待签到", "尚未签到", "外勤签到", "外勤打卡",
                 "前往签到", "马上签到"}
        bad = ("无法", "未到", "不在", "已签到", "成功", "定位中", "检查中", "加载中", "无需", "失败")
        for node in self.nodes:
            if not self.visible(node):
                continue
            first = re.sub(r"\s+", "", label(node).split("\n")[0].strip())
            if first in exact:
                return node
        for node in self.nodes:
            if not self.visible(node) or node.get("clickable") != "true":
                continue
            first = re.sub(r"\s+", "", label(node).split("\n")[0].strip())
            if first == "未签到" or any(b in first for b in bad):
                continue
            if "签到" in first or "打卡" in first:
                return node
        return None

    def field(self, index):
        if len(self.fields) != 2 or self.fields[1].get("password") != "true":
            raise FmaaError("请在智汇福大切换到账号密码登录页。")
        return self.fields[index]

    def center(self, node, *, web=False):
        left, top, right, bottom = bounds(node)
        if left >= right or top >= bottom:
            raise FmaaError("目标控件在显示区域外。")
        scale = 1
        if web and self.web is not None:
            _, y0, width, y1 = bounds(self.web)
            if width <= 0 or top < y0 or bottom > y1:
                raise FmaaError("签到按钮尚未完整显示。")
            scale = self.width / width
        x, y = round((left + right) * scale / 2), round((top + bottom) * scale / 2)
        if not (0 < x < self.width and 0 < y < self.height):
            raise FmaaError("目标控件超出屏幕。")
        return x, y


AGREEMENT_RE = re.compile(r"(同意.*(协议|政策)|登录即代表|已阅读并同意|用户协议.*隐私)")


def _agreement_target(screen):
    """定位协议勾选控件。

    返回 (勾选控件或 None, 是否已勾选 True/False/None, 协议文本节点或 None)。
    优先找与协议文本同一行的 CheckBox 或左侧小圆形控件，避免点到协议链接。
    """
    text_nodes = [n for n in screen.nodes
                  if label(n) and AGREEMENT_RE.search(re.sub(r"\s+", "", label(n)))]
    for tn in text_nodes:
        tl, tt, tr, tb = bounds(tn)
        if tl >= tr or tt >= tb:
            continue
        # 1) 同一行的 CheckBox
        for node in screen.nodes:
            if not node.get("class", "").endswith("CheckBox"):
                continue
            l, t, r, b = bounds(node)
            if l < r and t < b and b > tt and t < tb:
                return node, node.get("checked") == "true", tn
        # 2) 协议文本左侧的小圆形控件（ImageView/View 等）
        for node in screen.nodes:
            l, t, r, b = bounds(node)
            if l >= r or t >= b or node is tn:
                continue
            w, h = r - l, b - t
            if (b > tt and t < tb and r <= tl + 4
                    and 8 <= w <= 90 and 8 <= h <= 90
                    and abs(w - h) <= max(w, h) * 0.6):
                # 智汇福大的协议勾选框是自绘控件：未勾选为 View，勾选后为 ImageView
                cls = node.get("class", "")
                checked = True if cls.endswith("ImageView") else False
                return node, checked, tn
        return None, None, tn
    return None, None, None


def _agreement_point(node, is_checkbox):
    l, t, r, b = bounds(node)
    if is_checkbox:
        return (l + r) // 2, (t + b) // 2
    h = max(1, b - t)
    # 文本节点：勾选框在文字左侧；若节点本身包含整行则点在行首圆形处
    if l < 50:
        x = l + max(12, h // 2)
    else:
        x = l - max(12, h // 2)
    if x <= 2:
        x = l + max(12, h // 2)
    x = max(4, min(x, r - 4))
    return x, (t + b) // 2


def _agree_protocol(device, screen):
    """确保登录协议已勾选。协议行可能在首屏下方，会自动向下滑动查找并点击。"""
    scrolls = 0
    misses = 0
    for _ in range(8):
        checkbox, checked, text_node = _agreement_target(screen)
        target = checkbox if checkbox is not None else text_node
        if target is not None:
            if checked is True:
                return screen
            l, t, r, b = bounds(target)
            fully = l >= 0 and t >= 0 and r <= screen.width and b <= screen.height and l < r and t < b
            if not fully and scrolls < 5:
                log("向下滑动查找登录协议")
                with contextlib.suppress(FmaaError):
                    device.scroll(screen)
                scrolls += 1
                time.sleep(.45)
                try:
                    screen = device.screen()
                except FmaaError:
                    return screen
                continue
            if not fully:
                # 滑不动时退而求其次，点击屏幕内可见部分
                point = _agreement_point(target, checkbox is not None)
                point = (max(4, min(point[0], screen.width - 4)),
                         max(4, min(point[1], screen.height - 4)))
            else:
                point = _agreement_point(target, checkbox is not None)
            log("勾选同意用户协议")
            with contextlib.suppress(FmaaError):
                device.tap(point)
            time.sleep(.45)
            try:
                after = device.screen()
            except FmaaError:
                return screen
            # 误点进协议详情页时按返回键回到登录页
            if ("一键登录" not in after.text and "其他账户登录" not in after.text
                    and "登录" not in after.text
                    and ("用户协议" in after.text or "隐私协议" in after.text
                         or "隐私政策" in after.text)):
                with contextlib.suppress(FmaaError):
                    device.shell("input", "keyevent", "KEYCODE_BACK")
                time.sleep(.5)
                with contextlib.suppress(FmaaError):
                    after = device.screen()
            return after
        # 当前屏幕未发现协议节点：可能位于首屏下方，向下滑动查找；内容不再变化则结束
        if scrolls >= 4 or misses >= 2:
            return screen
        prev_text = screen.text
        with contextlib.suppress(FmaaError):
            device.scroll(screen)
        scrolls += 1
        time.sleep(.45)
        try:
            screen = device.screen()
        except FmaaError:
            return screen
        if screen.text == prev_text:
            misses += 1
        else:
            misses = 0
    return screen


def _scroll_to_top(device, screen, limit=5):
    """向上滑动回到页面顶部（找不到内容时避免停留在下方）。"""
    prev = screen.text
    for _ in range(limit):
        with contextlib.suppress(FmaaError):
            device.scroll_back(screen)
        time.sleep(.35)
        try:
            screen = device.screen()
        except FmaaError:
            break
        if screen.text == prev:
            break
        prev = screen.text
    return screen


def _find_visible_node(device, screen, names, max_scroll=4, scroll_back=True):
    """查找可点击目标；当前屏幕不可见时向下滑动，仍找不到再滑回顶部。"""
    def usable(sc):
        node = sc.find(*names)
        if node is None:
            return None, None
        point = sc.center_or_none(node)
        if point is None:
            return None, None
        return node, point

    node, point = usable(screen)
    if node is not None:
        return node, point, screen
    prev = screen.text
    for _ in range(max_scroll):
        with contextlib.suppress(FmaaError):
            device.scroll(screen)
        time.sleep(.45)
        try:
            screen = device.screen()
        except FmaaError:
            break
        node, point = usable(screen)
        if node is not None:
            return node, point, screen
        if screen.text == prev:
            break
        prev = screen.text
    if scroll_back:
        screen = _scroll_to_top(device, screen, max_scroll + 2)
        node, point = usable(screen)
        if node is not None:
            return node, point, screen
    return None, None, screen


def login(device, screen, user, method):
    username = str(user.get("username") or "").strip()
    password = str(user.get("password") or "")
    # 1) 勾选登录协议（可能在首屏下方，需要向下滑动）
    screen = _agree_protocol(device, screen)
    # 2) 回到顶部后寻找「一键登录」/「其他账户登录」
    screen = _scroll_to_top(device, screen, 6)
    quick, quick_point, screen = _find_visible_node(device, screen, ("一键登录",), 4)
    if quick is not None:
        ids = re.findall(r"(?<!\d)\d{8,14}(?!\d)", screen.text)
        if method == "quick" and (not username or username in ids):
            log("使用上次账号一键登录")
            device.tap(quick_point)
            return
        other, other_point, screen = _find_visible_node(
            device, screen, ("其他账户登录", "其他账号登录"), 4)
        if other is None or not username or not password:
            raise FmaaError("上次账号与配置不匹配，请核对学号或手动登录。")
        device.tap(other_point)
        time.sleep(1)
        screen = device.screen()
        # 账号密码登录页也可能需要先同意协议
        screen = _agree_protocol(device, screen)
        screen = _scroll_to_top(device, screen, 4)
    if not username or not password:
        raise FmaaError("请在配置页保存学号和密码，或在模拟器内先登录一次。")
    if not all(v.isascii() and v.isprintable() and "%s" not in v for v in (username, password)):
        raise FmaaError("凭据包含安卓输入命令不支持的字符，请手动登录后使用一键登录。")
    screen.field(1)
    log("使用配置中的学号和密码登录")
    device.fill(0, username)
    device.fill(1, password)
    screen = device.screen()
    button, button_point, screen = _find_visible_node(
        device, screen, ("登录", "登 录", "登  录"), 3)
    if button is None or username != label(screen.field(0)):
        raise FmaaError("未能确认学号或登录按钮，请手动检查登录页。")
    device.tap(button_point)


LOGIN_MARKERS = ("一键登录", "其他账户登录", "其他账号登录", "上次使用过的账号",
                 "登录即代表", "用户协议", "隐私协议", "隐私政策", "点击注册",
                 "账号登录", "密码登录", "短信登录", "验证码登录")


def _is_login_page(screen):
    text = screen.text
    if any(marker in text for marker in LOGIN_MARKERS):
        return True
    if screen.find("一键登录") is not None or screen.find("其他账户登录", "其他账号登录") is not None:
        return True
    return bool(screen.fields) and "登录" in text


def open_service(device, user, method):
    logged_in = switched = refreshed = opened = False
    opened_at = None
    login_at = None
    retries = 0
    scrolls = 0
    unknown = 0
    backs = 0
    refresh_polls = 0
    screen_errors = 0
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline:
        time.sleep(.7)
        try:
            screen = device.screen()
            screen_errors = 0
        except FmaaError:
            screen_errors += 1
            if screen_errors >= 6:
                raise
            continue
        text = screen.text
        entry = screen.find("晚点名签到", "晚点签到")
        if screen.web is not None and (opened or entry is not None or "晚点打卡" in text):
            if opened:
                return screen
            if refreshed:
                refresh_polls += 1
                if refresh_polls >= 6:
                    raise FmaaError("旧的签到页面未能关闭，请手动返回业务页后重试。")
                continue
            web_bounds = bounds(screen.web)
            controls = [n for n in screen.nodes if n.get("class") == "android.widget.Button"
                        and bounds(n)[3] > bounds(n)[1] and bounds(n)[3] <= web_bounds[1] * 1.5]
            if len(controls) < 2:
                raise FmaaError("检测到旧的签到页面，但未找到关闭按钮，请手动关闭后重试。")
            device.tap(screen.center(controls[-1]))
            refreshed = True
            refresh_polls = 0
            continue
        if opened:
            elapsed = time.monotonic() - (opened_at or time.monotonic())
            if elapsed > 45:
                raise FmaaError("打开晚点名签到失败：页面未出现，请检查智汇福大是否正常运行。")
            if elapsed > 8 and entry is not None and retries < 2:
                if (label(entry).split("\n")[0].strip() in ("晚点名签到", "晚点签到")
                        and bounds(entry)[3] - bounds(entry)[1] >= 4):
                    log("重新点击晚点名签到")
                    device.tap(screen.center(entry))
                    retries += 1
                    opened_at = time.monotonic()
            continue
        if re.search("短信验证码|滑块验证|请进行手机验证|密码错误|登录失败", text):
            raise FmaaError("请在智汇福大完成身份验证后重试。")
        if _is_login_page(screen):
            if not logged_in:
                login(device, screen, user, method)
                logged_in = True
                login_at = time.monotonic()
                continue
            # 登录后仍停留在登录页：可能是协议确认弹窗，或登录动作未生效
            for name in ("同意并登录", "同意并继续", "继续登录", "同意"):
                btn = screen.find(name)
                if btn is not None and (name != "同意" or "协议" in text or "隐私" in text):
                    point = screen.center_or_none(btn)
                    if point is not None:
                        log("确认同意协议并继续登录")
                        with contextlib.suppress(FmaaError):
                            device.tap(point)
                        login_at = time.monotonic()
                    break
            if login_at and time.monotonic() - login_at > 20:
                raise FmaaError("已点击登录但仍停留在登录页，请检查模拟器内是否需要勾选协议或手动登录一次。")
            continue
        on_business = any(key in text for key in ("我的服务", "学工管理", "学工服务"))
        if entry is not None and entry.get("clickable") == "true" and screen.visible(entry):
            height = bounds(entry)[3] - bounds(entry)[1]
            if height >= 4 and (on_business or screen.find_business_tab() is not None):
                log("打开晚点名签到")
                device.tap(screen.center(entry))
                opened = True
                opened_at = time.monotonic()
                continue
            if height < 4 and scrolls < 12:
                device.scroll(screen)
                scrolls += 1
                continue
        business = screen.find_business_tab()
        if business is not None and not switched:
            log("切换到业务页")
            device.tap(screen.center(business))
            switched = True
            scrolls = 0
            time.sleep(.6)
            continue
        if business is not None or on_business:
            if scrolls >= 12:
                raise FmaaError("未在业务页找到晚点名签到入口，请确认已登录并停留在智汇福大首页。")
            device.scroll(screen)
            scrolls += 1
            unknown = 0
            continue
        unknown += 1
        if unknown >= 6:
            if not logged_in and scrolls < 3:
                # 登录页内容可能因窗口过小未完整显示：先向下滑动再判断
                with contextlib.suppress(FmaaError):
                    device.scroll(screen)
                scrolls += 1
                unknown = 0
                continue
            if backs >= 2:
                raise FmaaError("未找到「业务」页中的晚点名签到入口，请确认已登录并停留在智汇福大首页。")
            with contextlib.suppress(FmaaError):
                device.shell("input", "keyevent", "KEYCODE_BACK")
                backs += 1
            unknown = 0
            scrolls = 0
            switched = False
            time.sleep(.7)
    if opened:
        raise FmaaError("签到页面加载超时，请检查模拟器网络后重试。")
    raise FmaaError("未能进入晚点名，请检查登录状态及业务页的服务入口。")


LOCATION_LOADING = ("定位中", "正在定位", "获取位置中", "正在获取", "获取中", "等待定位",
                    "定位加载中", "加载中", "请求中", "提交中", "检查中", "请稍候")
LOCATION_FAILED = ("定位权限未开启", "定位权限被拒绝", "无法调用智汇福大", "定位服务不可用",
                   "获取定位信息失败", "定位失败", "无法获取定位", "定位超时", "签到失败",
                   "打卡失败", "无签到范围数据", "签到异常", "无法签到")
OUT_OF_RANGE = ("不在签到范围内", "超出签到范围", "超出范围")
DONE_WORDS = ("已签到", "签到成功", "打卡成功", "今日已签到")
OUTSIDE_WORDS = ("未到签到时间", "不在签到时间范围内", "已过签到时间", "签到已结束", "非签到时段",
                 "暂无签到计划", "无考勤计划", "无晚点名清单", "无需签到", "无需打卡", "今日无需")


def location_ready(text):
    if any(marker in text for marker in LOCATION_LOADING):
        return False
    if any(marker in text for marker in LOCATION_FAILED + OUT_OF_RANGE):
        return False
    flat = re.sub(r"\s+", " ", text)
    if re.search(r"定位成功|定位完成|定位已完成|位置已获取|在签到范围内|已在签到范围内|"
                 r"已进入.{0,8}范围|已定位", flat):
        return True
    match = re.search(r"(?:当前位置|当前定位|定位地点|位置)[：:]\s*([^\s：:]+)", flat)
    if match:
        place = match.group(1).strip()
        if len(place) >= 2 and not re.fullmatch(r"[-—_·.]+|定位中|获取中|未知|暂无|加载中", place):
            return True
    return bool(re.search(r"[^\s：:]{2,}(?:省|市)[^\s：:]{1,}(?:区|县|路|街|大学)", flat))


def _visible_done(screen):
    for node in screen.nodes:
        if not screen.visible(node):
            continue
        first = label(node).split("\n")[0].strip()
        if any(re.match(rf"^{word}(?:[\s！!，,。:：]|$)", first) for word in DONE_WORDS):
            return True
    return False


def attend(device, screen, preview):
    deadline = time.monotonic() + 180
    submitted = False
    taps = 0
    last_tap = None
    previous = None
    scrolls = 0
    missing = 0
    lost = 0
    screen_errors = 0
    last_state = None
    last_text = ""
    out_since = None
    log("检查签到时段和定位")
    while time.monotonic() < deadline:
        text = screen.text
        now = time.monotonic()
        date_match = re.search(r"\d{4}-\d{2}-\d{2}", text)
        today = dt.datetime.now(dt.timezone(dt.timedelta(hours=8))).date().isoformat()
        if date_match and date_match.group() != today:
            raise FmaaError("页面日期与今天不符，请重新进入晚点名。")
        if _visible_done(screen):
            return "submitted" if submitted else "done"
        if any(word in text for word in OUTSIDE_WORDS):
            return "outside"
        fail_marker = next((m for m in LOCATION_FAILED if m in text), None)
        if fail_marker:
            raise FmaaError(f"页面提示异常：{fail_marker}。请核对 MuMu 的定位权限与应用设置。")
        out_marker = next((m for m in OUT_OF_RANGE if m in text), None)
        button = screen.find_sign_button()
        on_page = screen.web is not None and (
            "晚点名签到" in text or "晚点打卡" in text or button is not None
            or "签到时段" in text or "可签到校区" in text)
        if not on_page:
            lost += 1
            if lost >= 5:
                raise FmaaError("已离开晚点名签到页面，请重新进入。")
        else:
            lost = 0
            if not _visible_done(screen):
                last_text = re.sub(r"\s+", " ", text).strip()[:160]
            if out_marker is not None:
                previous = None
                out_since = out_since or now
                if now - out_since >= 8:
                    raise FmaaError("当前定位不在签到范围内，请确认模拟器已开启定位并位于可签到校区。")
            else:
                out_since = None
                located = location_ready(text)
                if button is not None and located and (preview or not submitted):
                    try:
                        point = screen.center(button, web=True)
                    except FmaaError as exc:
                        previous = None
                        if scrolls >= 8:
                            raise FmaaError(f"{exc} 请检查模拟器内的页面显示状态。") from None
                        log("签到按钮尚未完整显示，向下滑动页面")
                        device.scroll(screen)
                        scrolls += 1
                    else:
                        scrolls = 0
                        if preview:
                            if previous == point:
                                return "ready"
                            previous = point
                            if last_state != "preview":
                                log("签到按钮可见，等待定位确认")
                                last_state = "preview"
                        elif submitted:
                            if taps < 3 and (last_tap is None or now - last_tap >= 6):
                                log("页面仍显示可签到，重新点击签到")
                                device.tap(point)
                                taps += 1
                                last_tap = now
                        elif previous == point:
                            log("定位已确认，点击签到并等待回执")
                            device.tap(point)
                            submitted = True
                            taps = 1
                            last_tap = now
                            deadline = time.monotonic() + 45
                            previous = point
                        else:
                            previous = point
                elif not submitted:
                    previous = None
                    missing += 1
                    loading = any(marker in text for marker in LOCATION_LOADING)
                    # 页面可能因模拟器窗口过小把签到按钮挤到下方：多次未识别时向下滑动查找
                    if button is None and scrolls < 8 and missing >= (4 if loading else 2):
                        log("未识别到签到按钮，向下滑动页面")
                        with contextlib.suppress(FmaaError):
                            device.scroll(screen)
                        scrolls += 1
                        missing = 0
                    elif last_state != "loading":
                        log("等待签到页面加载或定位完成")
                        last_state = "loading"
                else:
                    scrolls = 0
                    missing = 0
        time.sleep(1)
        try:
            screen = device.screen()
            screen_errors = 0
        except FmaaError as exc:
            screen_errors += 1
            if screen_errors >= 8:
                raise exc
    if submitted:
        raise FmaaError("已点击签到，未确认回执，请在智汇福大查看结果。")
    hint = f"（最后页面文字：{last_text}）" if last_text else ""
    raise FmaaError(f"等待定位或签到按钮超时{hint}，请检查模拟器内的页面提示。")


def detect(cfg):
    """列出 MuMu 实例已开放的连接地址，供连接地址下拉框使用。"""
    try:
        return Device(cfg.get("fmaa") or {}).detected_addresses()
    except FmaaError:
        return []


def probe(cfg):
    """连接 MuMu 并连续截图三次，返回连接地址、耗时、分辨率和智汇福大安装情况。"""
    device = Device(cfg.get("fmaa") or {})
    with instance_lock(device.index):
        device.ensure_connected()
        installed = device.shell("pm", "path", PACKAGE).startswith("package:")
        timings = []
        size = (0, 0)
        for _ in range(3):
            elapsed, size = device.screenshot()
            timings.append(elapsed)
        return {"serial": device.serial, "timings": timings, "size": size, "installed": installed}


def run(cfg, *, preview=False):
    settings = cfg.get("fmaa") or {}
    minimize = bool(settings.get("minimize_emulator", False))
    shutdown_after = bool(settings.get("shutdown_after", False))
    device = Device(settings)
    result = None
    with instance_lock(device.index, wait=20):
        already_open = device.is_open()
        if already_open and (minimize or shutdown_after):
            log("检测到 MuMu 已提前打开，忽略最小化和签到后关闭设置")
        elif preview and (minimize or shutdown_after):
            log("签到预演：忽略最小化和签到后关闭设置")
        # 签到预演，或开始前 MuMu 就已经打开时，两个窗口/关闭设置都不生效。
        should_minimize = minimize and not preview and not already_open
        should_shutdown = shutdown_after and not preview and not already_open
        closed = False
        try:
            device.start(minimize=should_minimize)
            if should_minimize and not device.hidden_during_run:
                # 启动阶段可能因窗口创建稍晚而没隐藏成功，开始签到前再补一次。
                try:
                    device.hide_window()
                    device.hidden_during_run = True
                    log("已将 MuMu 窗口最小化")
                except FmaaError as exc:
                    log(f"最小化 MuMu 窗口失败：{exc}")
            screen = open_service(device, cfg.get("user") or {}, settings.get("login", "quick"))
            result = attend(device, screen, preview)
        finally:
            minimized = bool(should_minimize and device.hidden_during_run)
            finished = result in ("submitted", "done")
            if finished and should_shutdown:
                try:
                    device.shutdown()
                    closed = True
                    log(f"签到流程完成，已关闭 MuMu 实例 {device.index}")
                except FmaaError as exc:
                    log(f"关闭 MuMu 实例失败：{exc}")
            if minimized and not closed:
                try:
                    device.show_window()
                except FmaaError as exc:
                    log(f"恢复 MuMu 窗口失败：{exc}")
    return result
