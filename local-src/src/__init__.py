"""本地覆盖层的 ``src`` 包。

运行 ``local-src/main.py`` 时，``local-src`` 排在 ``sys.path`` 最前面，
``src.config`` / ``src.login`` 等模块优先从本地覆盖层加载；本地没有的模块
（``src.checkin``、``src.schedule``）回退到嵌套的上游项目
``fzu-auto-checkin-main/src``，全程不修改上游目录中的任何文件。
"""
from __future__ import annotations

import os
from pathlib import Path

_here = Path(__file__).resolve().parent
_project_root = _here.parent.parent
_env_root = os.environ.get("FZU_PROJECT_ROOT", "").strip()
if _env_root:
    _project_root = Path(_env_root)

_upstream_src = _project_root / "fzu-auto-checkin-main" / "src"
if _upstream_src.is_dir():
    _text = str(_upstream_src)
    if _text not in __path__:
        __path__.append(_text)
