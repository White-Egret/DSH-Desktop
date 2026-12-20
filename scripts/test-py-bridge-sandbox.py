#!/usr/bin/env python3
"""契约测试：execute_python_sandbox 的行为与说辞必须与实现一致。

用法（用带 dsh_bridge 的解释器跑，例如本机 Python 3.14）：
    python scripts/test-py-bridge-sandbox.py [py-bridge 目录]

不带参数时测仓库里的 src-tauri/resources/py-bridge；
也可以传入运行时副本目录（%APPDATA%\\com.dsh.desktop\\py-bridge），
确认已同步到本机的那份也是新文案。

这个脚本只读、不改任何源码，也不改沙箱的实现；它锁住两件事：
  ① 行为契约：内置 open 仍在、eval/exec/compile 已不在、危险模块导入被拒；
  ② 文本契约：工具描述与能力提示不再宣称「文件读写被拦截」，
     而是如实说明内置 open 与白名单文档库可以按路径读写文件。
"""
from __future__ import annotations

import builtins
import re
import sys
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_DIR = ROOT / "src-tauri" / "resources" / "py-bridge"
target = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else DEFAULT_DIR
if not target.is_dir():
    print(f"FAIL: py-bridge 目录不存在: {target}")
    sys.exit(1)

# 让目标目录里的模块优先于 site-packages 里的同名模块
sys.path.insert(0, str(target))

import dsh_bridge  # noqa: E402
import env_tools  # noqa: E402
import sandbox_tools  # noqa: E402

print(f"target: {target}")

failures: list[str] = []


def check(name: str, ok: bool, detail: str = "") -> None:
    print(f"[{'PASS' if ok else 'FAIL'}] {name}" + (f" — {detail}" if detail and not ok else ""))
    if not ok:
        failures.append(name)


# ---------- ① 行为契约（沙箱实现本身没有改，这些在改动前后都应当通过） ----------
safe = sandbox_tools.make_restricted_builtins()
check("builtins: open 仍可用（沙箱不是文件权限边界）", "open" in safe)
for name in ("eval", "exec", "compile"):
    check(f"builtins: {name} 已移除", name not in safe)
# 注意：__import__ 在实现里并没有被删掉，而是被替换成白名单守卫 _guard_import；
# 真正要拒绝的是「内置的、不受限的 __import__」。这条契约按实际语义断言。
check(
    "builtins: __import__ 不能绕过白名单（已被替换为 _guard_import）",
    "__import__" in safe
    and safe["__import__"] is sandbox_tools._guard_import
    and safe["__import__"] is not builtins.__import__,
)
for mod in ("os", "io", "pathlib", "subprocess", "socket"):
    try:
        sandbox_tools._guard_import(mod)
        blocked = False
    except sandbox_tools.SandboxImportBlocked:
        blocked = True
    except Exception as exc:  # noqa: BLE001
        blocked = False
        detail = f"{type(exc).__name__}: {exc}"
    else:
        detail = "没有抛异常"
    check(f"_guard_import({mod!r}) 抛 SandboxImportBlocked", blocked, "" if blocked else detail)
check(
    "ALLOWED_MODULES 含 docx，不含 os",
    "docx" in sandbox_tools.ALLOWED_MODULES and "os" not in sandbox_tools.ALLOWED_MODULES,
)

# ---------- ② 文本契约 ----------
tools = {t.name: t for t in dsh_bridge.get_registry().tools}
entry = tools.get("execute_python_sandbox")
check("registry 里有 execute_python_sandbox", entry is not None)
if entry is not None:
    desc = entry.description or ""
    check(
        "description: 不再把 open / 路径读写列为禁止项，也不再混称「一律 ImportError」",
        "一律 ImportError" not in desc
        and not re.search(r"禁止[^。；\n]*?(?:open|路径读写)", desc),
        desc[:160],
    )
    check(
        "description: 如实写明 open 与白名单文档库可以按路径读写文件",
        "open" in desc and "按路径读写文件" in desc,
    )
    check("description: 写明沙箱不是文件权限边界", "不是文件权限边界" in desc)

placeholder = env_tools._capabilities_section_placeholder()
live = env_tools.capability_prompt_text()
for label, text in (
    ("_capabilities_section_placeholder()", placeholder),
    ("capability_prompt_text()", live),
):
    check(
        f"{label}: 不再宣称文件读写被拦截",
        "文件读写一律被拦截" not in text and "网络 / 文件读写" not in text,
        text[:200],
    )
    check(
        f"{label}: 写明白名单文档库和内置 open 可按路径读写文件",
        "open" in text and "按路径读写文件" in text,
    )

if failures:
    print(f"\nFAILED: {len(failures)} 条契约未满足")
    for name in failures:
        print(f"  - {name}")
    sys.exit(1)

print("\nOK: 全部沙箱契约通过")
