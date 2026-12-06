#!/usr/bin/env python3
"""Check workspace dependency and source architecture boundaries (#166)."""
from __future__ import annotations

import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "artifacts" / "state" / "issue-166" / "workspace.json"

WORKER_ISOLATION_FILES = (
    "src/app/directory_loading.rs",
    "src/app/file_operation_worker.rs",
)
# Allow sibling background loader (super::library_loading::); forbid UI and coordinator modules.
WORKER_FORBIDDEN_RE = re.compile(
    r"\b(?:slint|asterfiles_ui)::|\bcrate::app::|\bsuper::(?!library_loading::)"
)
CALLBACK_FS_RE = re.compile(
    r"\bstd::fs::|(?<!::)\bfs::|\bFile::(?:open|create|create_new|options)\b|"
    r"\.(?:exists|is_dir|is_file|metadata|symlink_metadata|read_dir)\s*\("
)
CJK_LITERAL_RE = re.compile(r'"[^"]*[\u4e00-\u9fff][^"]*"')
COM_LIFECYCLE_ALLOWED = "crates/platform-windows/src/windows/com.rs"
COM_LIFECYCLE_RE = re.compile(
    r"\b(?:CoInitialize|CoInitializeEx|CoUninitialize|OleInitialize|OleUninitialize)\b"
)

# Frozen baselines for legacy dialog defaults / callback literals; counts must match exactly.
SLINT_CJK_BASELINES = {
    "ui/action-controls.slint": 1,
    "ui/confirmation-window.slint": 4,
    "ui/network-windows.slint": 26,
    "ui/operation-window.slint": 9,
}
CALLBACK_CJK_BASELINES = {
    "src/app/callbacks/context_menu.rs": 11,
}


def _strip_line_comment(line: str) -> str:
    return line.split("//", 1)[0]


def _code_without_strings(line: str) -> str:
    """Strip // comments and regular double-quoted strings so brace counting ignores literals."""
    code = _strip_line_comment(line)
    return re.sub(r'"(?:\\.|[^"\\])*"', '""', code)


def _strip_rust_tests(source: str) -> str:
    """Blank out items annotated with #[cfg(test)] while preserving original line numbers."""
    lines = source.splitlines()
    out: list[str] = []
    i = 0
    n = len(lines)
    while i < n:
        if lines[i].lstrip().startswith("#[cfg(test)]"):
            out.append("")
            i += 1
            depth = 0
            started = False
            while i < n:
                code = _code_without_strings(lines[i])
                out.append("")
                if not started and code.strip().startswith("#["):
                    i += 1
                    continue
                for ch in code:
                    if ch == "{":
                        depth += 1
                        started = True
                    elif ch == "}":
                        depth -= 1
                i += 1
                if started and depth <= 0:
                    break
                if not started and ";" in code:
                    break
            continue
        out.append(lines[i])
        i += 1
    return "\n".join(out)


def inspect_source_boundaries(root: Path) -> list[str]:
    violations: list[str] = []

    # 1. Background worker modules must not depend on UI or app coordinator modules.
    for rel_path in WORKER_ISOLATION_FILES:
        file_path = root / rel_path
        if not file_path.is_file():
            continue
        non_test = _strip_rust_tests(file_path.read_text(encoding="utf-8"))
        for line_no, line in enumerate(non_test.splitlines(), 1):
            code = _strip_line_comment(line)
            match = WORKER_FORBIDDEN_RE.search(code)
            if match:
                violations.append(
                    f"Worker module {rel_path}:{line_no} references forbidden symbol '{match.group(0)}'"
                )

    # 2. App/UI/callback modules must not invoke synchronous filesystem APIs on UI thread.
    fs_targets: list[Path] = []
    app_root = root / "src" / "app.rs"
    if app_root.is_file():
        fs_targets.append(app_root)
    for base in (root / "src" / "app" / "callbacks", root / "crates" / "ui" / "src"):
        if base.is_dir():
            fs_targets.extend(sorted(base.rglob("*.rs")))
    for file_path in fs_targets:
        rel_path = file_path.relative_to(root).as_posix()
        non_test = _strip_rust_tests(file_path.read_text(encoding="utf-8"))
        lines = non_test.splitlines()
        for idx, line in enumerate(lines):
            code = _strip_line_comment(line)
            if not CALLBACK_FS_RE.search(code):
                continue
            window = lines[max(0, idx - 2) : idx + 1]
            if any("// background-thread:" in candidate for candidate in window):
                continue
            violations.append(
                f"UI/callback module {rel_path}:{idx + 1} calls synchronous filesystem API without '// background-thread:' marker"
            )

    # 3. Prevent new hardcoded CJK literals and tighten baselines when legacy literals are removed.
    ui_dir = root / "ui"
    if ui_dir.is_dir():
        for file_path in sorted(ui_dir.rglob("*.slint")):
            rel_path = file_path.relative_to(root).as_posix()
            count = sum(
                1
                for line in file_path.read_text(encoding="utf-8").splitlines()
                if CJK_LITERAL_RE.search(_strip_line_comment(line))
            )
            limit = SLINT_CJK_BASELINES.get(rel_path, 0)
            if count > limit:
                violations.append(
                    f"Slint file {rel_path} has {count} hardcoded CJK literal line(s) (baseline limit: {limit}); move user-visible text to src/i18n.rs"
                )
            elif count < limit:
                violations.append(
                    f"Slint file {rel_path} CJK literal count dropped to {count} (baseline: {limit}); lower SLINT_CJK_BASELINES in tools/check_workspace.py"
                )

    callbacks_dir = root / "src" / "app" / "callbacks"
    if callbacks_dir.is_dir():
        for file_path in sorted(callbacks_dir.rglob("*.rs")):
            rel_path = file_path.relative_to(root).as_posix()
            non_test = _strip_rust_tests(file_path.read_text(encoding="utf-8"))
            count = sum(
                1
                for line in non_test.splitlines()
                if CJK_LITERAL_RE.search(_strip_line_comment(line))
            )
            limit = CALLBACK_CJK_BASELINES.get(rel_path, 0)
            if count > limit:
                violations.append(
                    f"Callback file {rel_path} has {count} hardcoded CJK literal line(s) (baseline limit: {limit}); move user-visible text to src/i18n.rs"
                )
            elif count < limit:
                violations.append(
                    f"Callback file {rel_path} CJK literal count dropped to {count} (baseline: {limit}); lower CALLBACK_CJK_BASELINES in tools/check_workspace.py"
                )

    # 4. Centralize COM/OLE apartment lifecycle in windows/com.rs so thread affinity and
    #    RPC_E_CHANGED_MODE balancing cannot drift or repeat #183.
    for base in (root / "crates", root / "src"):
        if not base.is_dir():
            continue
        for file_path in sorted(base.rglob("*.rs")):
            rel_path = file_path.relative_to(root).as_posix()
            if rel_path == COM_LIFECYCLE_ALLOWED:
                continue
            non_test = _strip_rust_tests(file_path.read_text(encoding="utf-8"))
            for line_no, line in enumerate(non_test.splitlines(), 1):
                code = _code_without_strings(line)
                match = COM_LIFECYCLE_RE.search(code)
                if match:
                    violations.append(
                        f"Direct COM/OLE lifecycle call '{match.group(0)}' in {rel_path}:{line_no}; "
                        "use crate::windows::com::ComApartment or OleApartment instead"
                    )

    return violations


def inspect(metadata: dict) -> dict:
    packages = {package["id"]: package for package in metadata["packages"]}
    members = {packages[key]["name"]: key for key in metadata["workspace_members"]}
    graph = {
        node["id"]: sorted({
            dependency["pkg"] for dependency in node["deps"]
            if any(kind["kind"] is None for kind in dependency["dep_kinds"])
        })
        for node in metadata["resolve"]["nodes"]
    }

    def names(ids):
        return {packages[key]["name"] for key in ids}

    def reachable(package):
        visited = set()
        pending = list(graph[members[package]])
        while pending:
            dependency = pending.pop()
            if dependency not in visited:
                visited.add(dependency)
                pending.extend(graph[dependency])
        return names(visited)

    violations = []
    for package in ("asterfiles", "asterfiles-domain", "asterfiles-platform-windows",
                    "asterfiles-webdav", "asterfiles-ui"):
        if package not in members:
            violations.append(f"Missing workspace member: {package}")
    if "asterfiles-domain" in members:
        forbidden = reachable("asterfiles-domain") & {"windows", "windows-sys", "slint"}
        if forbidden:
            violations.append(f"Domain depends on forbidden packages: {sorted(forbidden)}")
    if "asterfiles" in members:
        forbidden = names(graph[members["asterfiles"]]) & {"windows", "windows-sys", "windows-core"}
        if forbidden:
            violations.append(f"Application directly depends on Windows bindings: {sorted(forbidden)}")
    if "asterfiles-ui" in members:
        forbidden = reachable("asterfiles-ui") & {
            "asterfiles-domain", "asterfiles-platform-windows", "asterfiles-webdav"
        }
        if forbidden:
            violations.append(f"UI depends on application services: {sorted(forbidden)}")
    return {
        "issue": 166,
        "status": "failed" if violations else "passed",
        "violations": violations,
        "workspace_members": sorted(members),
        "packages": {key: {"name": value["name"], "version": value["version"]}
                     for key, value in sorted(packages.items())},
        "normal_dependencies": dict(sorted(graph.items())),
    }


def main() -> int:
    result = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1"], cwd=ROOT,
        stdout=subprocess.PIPE, text=True, encoding="utf-8", check=True,
    )
    report = inspect(json.loads(result.stdout))
    source_violations = inspect_source_boundaries(ROOT)
    report["source_checks"] = {
        "status": "failed" if source_violations else "passed",
        "violations": source_violations,
    }
    if source_violations:
        report["violations"].extend(source_violations)
        report["status"] = "failed"
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({"event": "workspace_architecture", "status": report["status"],
                      "artifact": str(OUTPUT), "violations": report["violations"]}), flush=True)
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    sys.exit(main())
