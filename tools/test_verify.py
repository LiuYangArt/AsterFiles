#!/usr/bin/env python3
"""Regression tests for the validation orchestrator."""

from __future__ import annotations

import importlib.util
import json
import io
import tempfile
import unittest
from contextlib import redirect_stderr
from pathlib import Path
from unittest.mock import patch


MODULE_PATH = Path(__file__).with_name("verify.py")
SPEC = importlib.util.spec_from_file_location("asterfiles_verify", MODULE_PATH)
assert SPEC and SPEC.loader
verify = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(verify)


WORKSPACE_SPEC = importlib.util.spec_from_file_location("workspace_check", MODULE_PATH.with_name("check_workspace.py"))
assert WORKSPACE_SPEC and WORKSPACE_SPEC.loader
workspace_check = importlib.util.module_from_spec(WORKSPACE_SPEC)
WORKSPACE_SPEC.loader.exec_module(workspace_check)


class WorkspaceBoundaryTests(unittest.TestCase):
    def fixture(self):
        names = ["asterfiles", "asterfiles-domain", "asterfiles-platform-windows",
                 "asterfiles-webdav", "asterfiles-ui", "windows", "slint", "helper"]
        return {
            "packages": [{"id": name, "name": name, "version": "1.0.0"} for name in names],
            "workspace_members": names[:5],
            "resolve": {"nodes": [{"id": name, "deps": []} for name in names]},
        }

    def connect(self, data, source, destination, kind=None):
        node = next(node for node in data["resolve"]["nodes"] if node["id"] == source)
        node["deps"].append({"pkg": destination, "dep_kinds": [{"kind": kind}]})

    def test_normal_graph_ignores_dev_and_build_dependencies(self):
        data = self.fixture()
        self.connect(data, "asterfiles-domain", "windows", "dev")
        self.connect(data, "asterfiles-domain", "slint", "build")
        self.connect(data, "asterfiles-platform-windows", "windows")
        self.connect(data, "asterfiles-ui", "slint")
        self.assertEqual(workspace_check.inspect(data)["status"], "passed")

    def test_transitive_domain_and_ui_dependencies_are_rejected(self):
        data = self.fixture()
        self.connect(data, "asterfiles-domain", "helper")
        self.connect(data, "helper", "windows")
        self.connect(data, "asterfiles-ui", "asterfiles-webdav")
        report = workspace_check.inspect(data)
        self.assertEqual(report["status"], "failed")
        self.assertEqual(len(report["violations"]), 2)

    def test_missing_members_and_direct_application_bindings_are_rejected(self):
        data = self.fixture()
        data["workspace_members"].remove("asterfiles-ui")
        self.connect(data, "asterfiles", "windows")
        report = workspace_check.inspect(data)
        self.assertEqual(report["status"], "failed")
        self.assertEqual(len(report["violations"]), 2)

    def test_source_boundaries_accept_clean_tree_and_marked_background_fs(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "src" / "app" / "callbacks").mkdir(parents=True)
            (root / "ui").mkdir(parents=True)
            (root / "src" / "app.rs").write_text(
                "fn ok() { let _ = crate::fs::is_directory_work_path(p); }\n"
                "fn bg(p: &std::path::Path) {\n"
                "    // background-thread: spawned worker\n"
                "    let _ = fs::read_dir(p);\n"
                "}\n",
                encoding="utf-8",
            )
            (root / "src" / "app" / "directory_loading.rs").write_text(
                "#[cfg(test)]\nfn test_only() { use super::AppState; }\n"
                "pub fn load() { let _ = super::library_loading::start; }\n"
                "#[cfg(test)]\nmod tests { use super::*; }\n",
                encoding="utf-8",
            )
            (root / "src" / "app" / "callbacks" / "address.rs").write_text(
                "fn f(p: &std::path::Path) -> bool {\n"
                "    // background-thread: off UI thread\n"
                "    let ok =\n"
                "        p.is_dir();\n"
                "    ok\n"
                "}\n",
                encoding="utf-8",
            )
            (root / "ui" / "tab-bar.slint").write_text(
                'export component TabBar { in property <string> label: "Tab"; }\n',
                encoding="utf-8",
            )
            self.assertEqual(workspace_check.inspect_source_boundaries(root), [])

    def test_source_boundaries_reject_worker_leaks_after_cfg_test_ui_fs_and_cjk_drift(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "src" / "app" / "callbacks").mkdir(parents=True)
            (root / "ui").mkdir(parents=True)
            # Item-level #[cfg(test)] must NOT mask non-test code that follows it.
            (root / "src" / "app" / "directory_loading.rs").write_text(
                "#[cfg(test)]\nfn helper() { let _ = slint::SharedString::new(); }\n"
                "fn prod() {\n"
                "    let _ = super::AppState;\n"
                "    let _ = crate::app::AppState;\n"
                "    let _ = slint::SharedString::new();\n"
                "}\n",
                encoding="utf-8",
            )
            (root / "src" / "app.rs").write_text(
                "fn bad_ui_fs(p: &std::path::Path) {\n"
                "    let _ = std::fs::create_dir_all(p);\n"
                "    let _ = fs::read_dir(p);\n"
                "    let _ = File::open(p);\n"
                "}\n",
                encoding="utf-8",
            )
            (root / "src" / "app" / "callbacks" / "tabs.rs").write_text(
                'fn f(p: &std::path::Path) -> bool { let _ = "新建标签"; p.is_dir() }\n',
                encoding="utf-8",
            )
            (root / "ui" / "tab-bar.slint").write_text(
                'export component TabBar { in property <string> label: "标签"; }\n',
                encoding="utf-8",
            )
            # Baseline file with fewer CJK literals than frozen baseline must fail to tighten it.
            (root / "ui" / "action-controls.slint").write_text(
                'export component CloseButton { in property <string> label: "Close"; }\n',
                encoding="utf-8",
            )
            violations = workspace_check.inspect_source_boundaries(root)
            self.assertEqual(len(violations), 10)
            joined = "\n".join(violations)
            self.assertIn("directory_loading.rs:4", joined)
            self.assertIn("directory_loading.rs:5", joined)
            self.assertIn("directory_loading.rs:6", joined)
            self.assertIn("src/app.rs:2", joined)
            self.assertIn("src/app.rs:3", joined)
            self.assertIn("src/app.rs:4", joined)
            self.assertIn("tabs.rs", joined)
            self.assertIn("tab-bar.slint", joined)
            self.assertIn("lower SLINT_CJK_BASELINES", joined)

    def test_source_boundaries_reject_direct_com_ole_lifecycle_outside_com_module(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            windows_dir = root / "crates" / "platform-windows" / "src" / "windows"
            windows_dir.mkdir(parents=True)
            # Centralized com.rs is allowed to call raw COM/OLE lifecycle APIs.
            (windows_dir / "com.rs").write_text(
                "pub(crate) fn init() {\n"
                "    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED); CoUninitialize(); }\n"
                "    unsafe { let _ = OleInitialize(None); OleUninitialize(); }\n"
                "}\n",
                encoding="utf-8",
            )
            # Reproduces the real #183 bug shape outside com.rs, plus #[cfg(test)] probe that should pass.
            (root / "crates" / "platform-windows" / "src" / "lib.rs").write_text(
                "fn explorer_pinned_locations() {\n"
                "    struct ComGuard;\n"
                "    impl Drop for ComGuard { fn drop(&mut self) { unsafe { CoUninitialize() }; } }\n"
                "    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();\n"
                "    let _guard = initialized.then_some(ComGuard);\n"
                "}\n"
                "#[cfg(test)]\n"
                "mod tests {\n"
                "    fn probe() { unsafe { CoInitializeEx(None, COINIT_MULTITHREADED); CoUninitialize(); } }\n"
                "}\n",
                encoding="utf-8",
            )
            (windows_dir / "clipboard.rs").write_text(
                "fn bad_ole() {\n"
                '    let _msg = "CoInitializeEx mentioned in string is ignored";\n'
                "    let _ = unsafe { OleInitialize(None) };\n"
                "    unsafe { OleUninitialize() };\n"
                "}\n",
                encoding="utf-8",
            )
            violations = workspace_check.inspect_source_boundaries(root)
            self.assertEqual(len(violations), 4)
            joined = "\n".join(violations)
            self.assertIn("crates/platform-windows/src/lib.rs:3", joined)
            self.assertIn("crates/platform-windows/src/lib.rs:4", joined)
            self.assertIn("crates/platform-windows/src/windows/clipboard.rs:3", joined)
            self.assertIn("crates/platform-windows/src/windows/clipboard.rs:4", joined)
            self.assertIn("use crate::windows::com::ComApartment or OleApartment instead", joined)
            self.assertNotIn("com.rs", joined)
            self.assertNotIn("clipboard.rs:2", joined)


class VerifyTests(unittest.TestCase):
    def test_real_failure_writes_log_summary_and_returns_nonzero(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            summary_path = root / "summary.json"
            steps = [
                ("failure-probe", [verify.sys.executable, "-c", "print('probe evidence'); raise SystemExit(7)"]),
                ("must-not-run", [verify.sys.executable, "-c", "raise SystemExit(0)"]),
            ]
            with patch.multiple(verify, VERIFY_DIR=root, LOG_DIR=root, STATE_DIR=root, SUMMARY=summary_path), patch.object(
                verify, "worktree_fingerprint", return_value="probe"
            ), patch.object(verify, "validation_steps", return_value=steps), patch.object(verify, "emit"):
                self.assertEqual(verify.main(["--skip-process-check"]), 1)
            summary = json.loads(summary_path.read_text(encoding="utf-8"))
            self.assertEqual(summary["status"], "failed")
            self.assertEqual(summary["steps"][0]["exit_code"], 7)
            self.assertEqual(summary["steps"][1]["status"], "skipped")
            self.assertIn("probe evidence", (root / "verify-failure-probe.log").read_text(encoding="utf-8"))

    def test_missing_executable_is_a_logged_failure(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with patch.object(verify, "LOG_DIR", root), patch.object(verify, "emit"):
                result = verify.run_step("missing", [str(root / "missing.exe")])
            self.assertEqual(result["status"], "failed")
            self.assertIn("Unable to start", Path(result["log"]).read_text(encoding="utf-8"))

    def test_missing_pester_failure_appends_install_hint(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with patch.object(verify, "LOG_DIR", root), patch.object(verify, "emit"):
                result = verify.run_step(
                    "publish-tests",
                    [verify.sys.executable, "-c", "print('Module Pester not found'); raise SystemExit(1)"],
                )
            self.assertEqual(result["status"], "failed")
            log_text = Path(result["log"]).read_text(encoding="utf-8")
            self.assertIn("Install-Module Pester -RequiredVersion 4.10.1", log_text)

    def test_setup_failure_writes_summary(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            summary_path = root / "summary.json"
            with patch.multiple(verify, VERIFY_DIR=root, LOG_DIR=root, STATE_DIR=root, SUMMARY=summary_path), patch.object(
                verify, "stop_repository_processes", side_effect=RuntimeError("process inspection failed")
            ), patch.object(verify, "emit"):
                self.assertEqual(verify.main([]), 1)
            summary = json.loads(summary_path.read_text(encoding="utf-8"))
            self.assertEqual(summary["steps"][0]["name"], "setup")
            self.assertEqual(summary["status"], "failed")
            self.assertIn("process inspection failed", (root / "verify-setup.log").read_text(encoding="utf-8"))

    def test_dependency_checks_and_builds_use_lockfile(self) -> None:
        for name, command in verify.validation_steps(False, True):
            if name in {"clippy", "test", "debug", "release"} or name.endswith("-profile"):
                self.assertIn("--locked", command)

    def test_validation_checks_all_workspace_members(self) -> None:
        for quick in (True, False):
            steps = dict(verify.validation_steps(quick, True))
            self.assertEqual(steps["format"], ["cargo", "fmt", "--all", "--check"])
            self.assertIn("--workspace", steps["clippy"])
            self.assertIn("--workspace", steps["test"])
            self.assertEqual(steps["debug"], ["cargo", "build", "--locked"])
            self.assertEqual(steps["release"], ["cargo", "build", "--release", "--locked"])

    def test_performance_profiles_are_isolated_in_every_mode(self) -> None:
        profiles = [
            ("large-directory-profile", "app::large_directory_tests::issue_175_large_directory_load_selection_and_scroll_profile"),
            ("icons-profile", "app::file_images_tests::issue_175_icons_real_shell_and_pixel_updates_stay_viewport_bounded"),
            ("resize-profile", "app::refresh_tests::issue_162_resize_performance"),
            ("selection-profile", "app::selection_scale_tests::issue_161_large_directory_selection_patches_rows_without_quadratic_lookups"),
        ]
        for quick in (True, False):
            for release in (True, False):
                with self.subTest(quick=quick, release=release):
                    steps = verify.validation_steps(quick, release)
                    commands = dict(steps)
                    self.assertEqual(
                        commands["test"],
                        ["cargo", "test", "--workspace", "--locked", "--"]
                        + [argument for _, test in profiles for argument in ("--skip", test)]
                        + [argument for test in verify.LIVE_SHELL_TESTS for argument in ("--skip", test)],
                    )
                    names = [name for name, _ in steps]
                    previous = "test"
                    for name, test in profiles:
                        self.assertEqual(
                            commands[name],
                            ["cargo", "test", "--locked", "-p", "asterfiles", "--bin", "asterfiles",
                             test, "--", "--exact", "--nocapture", "--test-threads=1"],
                        )
                        self.assertEqual(names.count(name), 1)
                        self.assertLess(names.index(previous), names.index(name))
                        self.assertLess(names.index(name), names.index("debug"))
                        previous = name

    def test_live_shell_tests_run_only_in_ci_or_on_request(self) -> None:
        self.assertEqual(len(verify.LIVE_SHELL_TESTS), 3)
        self.assertFalse(verify.live_shell_enabled(False, {}))
        self.assertFalse(verify.live_shell_enabled(False, {"GITHUB_ACTIONS": "false"}))
        self.assertTrue(verify.live_shell_enabled(False, {"GITHUB_ACTIONS": "true"}))
        self.assertTrue(verify.live_shell_enabled(True, {}))
        self.assertTrue(verify.parse_args(["--quick", "--live-shell"]).live_shell)
        for quick in (True, False):
            local = dict(verify.validation_steps(quick, False))
            self.assertNotIn("live-shell-tests", local)
            ci = verify.validation_steps(quick, False, live_shell=True)
            names = [name for name, _ in ci]
            commands = dict(ci)
            self.assertEqual(
                commands["live-shell-tests"],
                ["cargo", "test", "--locked", "-p", "asterfiles-platform-windows", "--lib",
                 "--", "--exact", "--test-threads=1", *verify.LIVE_SHELL_TESTS],
            )
            for test in verify.LIVE_SHELL_TESTS:
                self.assertEqual(commands["test"][commands["test"].index(test) - 1], "--skip")
            self.assertLess(names.index("test"), names.index("live-shell-tests"))
            self.assertLess(names.index("live-shell-tests"), names.index("debug"))
            self.assertEqual("agent-shell-launcher" in names, not quick)
            self.assertNotIn("agent-shell-launcher", local)

    def test_profile_failure_stops_build_and_scenarios(self) -> None:
        for failed_profile in ("large-directory-profile", "icons-profile", "resize-profile", "selection-profile"):
            with self.subTest(profile=failed_profile):
                calls = []

                def runner(name: str, command: list[str]) -> dict[str, object]:
                    calls.append(name)
                    failed = name == failed_profile
                    return {
                        "name": name,
                        "command": command,
                        "status": "failed" if failed else "passed",
                        "exit_code": 1 if failed else 0,
                    }

                with patch.object(verify, "emit"):
                    results = verify.execute_steps(
                        verify.validation_steps(quick=False, include_release=True),
                        keep_going=False,
                        runner=runner,
                    )
                self.assertEqual(calls[-1], failed_profile)
                for result in results[len(calls):]:
                    self.assertEqual(result["status"], "skipped")
                    self.assertEqual(result["reason"], f"stopped after {failed_profile}")

    def test_ci_uploads_performance_reports(self) -> None:
        workflow = (verify.ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        self.assertIn("            artifacts/perf/\n", workflow)

    def test_workspace_architecture_is_checked_in_every_mode(self) -> None:
        for quick in (True, False):
            steps = dict(verify.validation_steps(quick, True))
            self.assertEqual(steps["architecture"], [verify.sys.executable, str(verify.ROOT / "tools" / "check_workspace.py")])

    def test_modes_are_mutually_exclusive(self) -> None:
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            verify.parse_args(["--quick", "--release"])

    def test_validation_starts_with_build_cache_maintenance(self) -> None:
        first_name, first_command = verify.validation_steps(True, False)[0]
        self.assertEqual(first_name, "build-cache")
        self.assertEqual(first_command, [verify.sys.executable, str(verify.ROOT / "tools" / "build.py"), "prepare"])

    def test_finish_issue_tests_are_part_of_every_validation_mode(self) -> None:
        for quick in (True, False):
            steps = dict(verify.validation_steps(quick=quick, include_release=False))
            self.assertEqual(
                steps["finish-issue-tests"],
                [
                    "pwsh",
                    "-NoLogo",
                    "-NoProfile",
                    "-Command",
                    "Import-Module Pester -RequiredVersion 4.10.1 -ErrorAction Stop; Invoke-Pester -Script '.\\tools\\test_finish_issue.ps1' -EnableExit",
                ],
            )

    def test_validation_modes_build_debug_exactly_once(self) -> None:
        for quick in (True, False):
            steps = verify.validation_steps(quick=quick, include_release=False)
            self.assertEqual(sum(command == ["cargo", "build", "--locked"] for _, command in steps), 1)

    def test_full_validation_reuses_debug_for_scenarios(self) -> None:
        steps = verify.validation_steps(quick=False, include_release=False)
        scenario_commands = [command for name, command in steps if name.startswith("agent-")]
        self.assertTrue(scenario_commands)
        self.assertTrue(all(command[0] == str(verify.DEBUG) for command in scenario_commands))
        self.assertTrue(all("cargo" not in command for command in scenario_commands))

    def test_windows_libraries_scenario_uses_debug_and_stable_artifact(self) -> None:
        steps = dict(verify.scenario_steps())
        command = steps["agent-windows-libraries"]

        self.assertEqual(command[0], str(verify.DEBUG))
        self.assertEqual(
            command[1:],
            [
                "--agent-scenario",
                "windows-libraries",
                "--no-ui",
                "--agent-state-out",
                str(verify.STATE_DIR / "windows-libraries" / "foundation.json"),
            ],
        )

    def test_drive_capacity_scenario_uses_debug_and_stable_artifact(self) -> None:
        steps = dict(verify.scenario_steps())
        command = steps["agent-drive-capacity"]

        self.assertEqual(command[0], str(verify.DEBUG))
        self.assertEqual(
            command[1:],
            [
                "--agent-scenario",
                "drive-capacity",
                "--no-ui",
                "--agent-state-out",
                str(verify.STATE_DIR / "drives" / "capacity.json"),
            ],
        )

    def test_file_operation_center_uses_one_mixed_task_artifact(self) -> None:
        steps = dict(verify.scenario_steps())
        command = steps["agent-file-operation-center"]
        self.assertEqual(
            command[1:],
            [
                "--agent-scenario",
                "file-operation-center",
                "--no-ui",
                "--agent-state-out",
                str(verify.STATE_DIR / "file-operations" / "task-center.json"),
            ],
        )
        self.assertNotIn("agent-file-operation-running", steps)

    def test_fail_fast_skips_following_steps(self) -> None:
        calls = []

        def runner(name: str, command: list[str]) -> dict[str, object]:
            calls.append(name)
            return {
                "name": name,
                "command": command,
                "status": "failed" if name == "first" else "passed",
                "exit_code": 1 if name == "first" else 0,
            }

        with patch.object(verify, "emit"):
            results = verify.execute_steps(
                [("first", ["false"]), ("second", ["true"])],
                keep_going=False,
                runner=runner,
            )
        self.assertEqual(calls, ["first"])
        self.assertEqual(results[1]["status"], "skipped")

    def test_keep_going_runs_following_steps(self) -> None:
        calls = []

        def runner(name: str, command: list[str]) -> dict[str, object]:
            calls.append(name)
            return {
                "name": name,
                "command": command,
                "status": "failed" if name == "first" else "passed",
                "exit_code": 1 if name == "first" else 0,
            }

        verify.execute_steps(
            [("first", ["false"]), ("second", ["true"])],
            keep_going=True,
            runner=runner,
        )
        self.assertEqual(calls, ["first", "second"])

    def test_validation_reuse_requires_matching_fingerprint_and_debug_build(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            stamp = root / "stamp.json"
            debug = root / "asterfiles.exe"
            debug.write_bytes(b"debug")
            stamp.write_text(
                json.dumps(
                    {
                        "schema_version": 1,
                        "status": "passed",
                        "fingerprint": "same",
                    }
                ),
                encoding="utf-8",
            )
            self.assertTrue(verify.reusable_full_validation(stamp, "same", debug))
            self.assertFalse(verify.reusable_full_validation(stamp, "changed", debug))
            debug.unlink()
            self.assertFalse(verify.reusable_full_validation(stamp, "same", debug))

    def test_reused_validation_points_to_preserved_full_summary(self) -> None:
        self.assertNotEqual(verify.SUMMARY, verify.FULL_DEBUG_SUMMARY)

    def test_default_full_debug_reuses_matching_validation_without_rebuilding(self) -> None:
        with patch.object(
            verify, "stop_repository_processes", return_value=[]
        ), patch.object(verify, "worktree_fingerprint", return_value="same"), patch.object(
            verify, "reusable_full_validation", return_value=True
        ), patch.object(verify, "run_step") as run_step, patch.object(
            verify, "execute_steps"
        ) as execute_steps, patch.object(
            verify, "write_summary", return_value={"status": "passed", "generated_utc": "now"}
        ) as write_summary, patch.object(
            verify, "emit"
        ):
            self.assertEqual(verify.main([]), 0)
            run_step.assert_not_called()
            execute_steps.assert_not_called()
            self.assertTrue(write_summary.call_args.args[2])

    def test_process_filter_only_matches_repository_builds(self) -> None:
        self.assertTrue(verify.same_path(verify.DEBUG, verify.DEBUG))
        self.assertFalse(
            verify.same_path(
                Path(r"C:\OtherProject\target\debug\asterfiles.exe"), verify.DEBUG
            )
        )

    def test_stop_repository_processes_ignores_other_projects(self) -> None:
        with patch.object(
            verify,
            "process_rows",
            return_value=[(7, Path(r"C:\OtherProject\target\debug\asterfiles.exe"))],
        ), patch.object(verify, "run_capture") as run_capture:
            self.assertEqual(verify.stop_repository_processes(), [])
            run_capture.assert_not_called()

    def test_stop_repository_processes_stops_repository_debug_build(self) -> None:
        completed = verify.subprocess.CompletedProcess([], 0, "", "")
        with patch.object(
            verify, "process_rows", return_value=[(42, verify.DEBUG)]
        ), patch.object(verify, "run_capture", return_value=completed) as run_capture, patch.object(
            verify, "emit"
        ):
            self.assertEqual(verify.stop_repository_processes(), [42])
            self.assertIn("42", run_capture.call_args.args[0][-1])


if __name__ == "__main__":
    unittest.main()
