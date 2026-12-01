from __future__ import annotations

import importlib.util
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest.mock import Mock, patch


SCRIPT = Path(__file__).with_name("benchmark_cc_switch.py")
SPEC = importlib.util.spec_from_file_location("benchmark_cc_switch", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
benchmark = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = benchmark
SPEC.loader.exec_module(benchmark)


class BenchmarkMarkerTests(unittest.TestCase):
    def test_sessions_loaded_requires_a_published_manifest(self) -> None:
        screen = "Sessions  Title  Time  Messages"
        self.assertFalse(
            benchmark.tui_sessions_loaded_marker(screen, "claude", False)
        )
        self.assertTrue(
            benchmark.tui_sessions_loaded_marker(screen, "claude", True)
        )

    def test_next_page_does_not_accept_a_first_page_relative_time(self) -> None:
        self.assertFalse(
            benchmark.tui_sessions_next_page_marker("Sessions  2 hr ago", 120)
        )
        self.assertTrue(
            benchmark.tui_sessions_next_page_marker("Page 2 · 101-120", 120)
        )

    def test_usage_loaded_rejects_the_loading_frame(self) -> None:
        self.assertFalse(
            benchmark.tui_usage_loaded_marker(
                "Usage Statistics  7 days · Loading...  Usage Trend"
            )
        )
        self.assertTrue(
            benchmark.tui_usage_loaded_marker(
                "Usage Statistics  7 days · 48,064 requests · 1.2M tokens"
            )
        )

    def test_usage_loaded_accepts_a_nonzero_total_ending_in_zero(self) -> None:
        self.assertTrue(
            benchmark.tui_usage_loaded_marker(
                "Usage Statistics  7 days · 1,000 requests · 2.1M tokens"
            )
        )

    def test_manifest_snapshots_are_scoped_to_the_selected_app(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            cc_dir = Path(directory)
            paths = types.SimpleNamespace(cc_dir=cc_dir)
            claude_pointer = (
                cc_dir / "session-pages-v1" / "claude" / "current.json"
            )
            claude_pointer.parent.mkdir(parents=True)
            claude_pointer.write_bytes(b"claude-v1")

            self.assertIsNone(
                benchmark.session_manifest_pointer_snapshot(paths, "codex")
            )
            self.assertEqual(
                benchmark.session_manifest_pointer_snapshot(paths, "claude"),
                b"claude-v1",
            )

            codex_pointer = (
                cc_dir / "session-pages-v1" / "codex" / "current.json"
            )
            codex_pointer.parent.mkdir(parents=True)
            codex_pointer.write_bytes(b"codex-v1")
            before = benchmark.session_manifest_pointer_snapshot(paths, "codex")
            claude_pointer.write_bytes(b"claude-v2")
            self.assertEqual(
                benchmark.session_manifest_pointer_snapshot(paths, "codex"),
                before,
                "a Claude publication must not finish a Codex refresh",
            )
            codex_pointer.write_bytes(b"codex-v2")
            self.assertNotEqual(
                benchmark.session_manifest_pointer_snapshot(paths, "codex"),
                before,
            )


class BenchmarkStartupTests(unittest.TestCase):
    def test_failed_startup_closes_session(self) -> None:
        for readiness in (("home did not load",), (None, "provider did not load")):
            with self.subTest(readiness=readiness):
                with (
                    patch.object(benchmark, "reset_provider_cli"),
                    patch.object(benchmark, "TuiSession") as sessions,
                ):
                    session = sessions.return_value
                    session.wait_for.side_effect = [
                        TimeoutError(message) if message else 0 for message in readiness
                    ]
                    with self.assertRaisesRegex(benchmark.BenchmarkAbort, readiness[-1]):
                        benchmark.benchmark_tui(
                            benchmark.Metrics(), Path("fixture"), None,
                            iterations=1, warmup=0, sessions_per_app=1,
                            operation_set=benchmark.OPERATION_SET_CI_BLOCKING,
                            fail_fast=True,
                        )
                    session.close.assert_called_once_with()


    def test_startup_error_remains_primary_when_cleanup_fails(self) -> None:
        with (
            patch.object(benchmark, "reset_provider_cli"),
            patch.object(benchmark, "TuiSession") as sessions,
            patch.object(benchmark, "log") as log,
        ):
            session = sessions.return_value
            session.wait_for.side_effect = TimeoutError("home did not load")
            session.close.side_effect = OSError("cleanup failed")
            with self.assertRaisesRegex(benchmark.BenchmarkAbort, "home did not load"):
                benchmark.benchmark_tui(
                    benchmark.Metrics(), Path("fixture"), None,
                    iterations=1, warmup=0, sessions_per_app=1,
                    operation_set=benchmark.OPERATION_SET_CI_BLOCKING,
                    fail_fast=True,
                )
            session.close.assert_called_once_with()
            log.assert_any_call("  TUI claude startup cleanup failed: cleanup failed")

    def test_close_releases_terminal_when_process_operation_fails(self) -> None:
        session = benchmark.TuiSession.__new__(benchmark.TuiSession)
        session.master = 42
        session.send = Mock()
        session.proc = Mock()
        session.proc.poll.side_effect = OSError("process poll failed")
        with patch.object(benchmark.os, "close") as close_fd:
            with self.assertRaisesRegex(OSError, "process poll failed"):
                session.close()
            close_fd.assert_called_once_with(session.master)


    def test_tui_session_releases_both_descriptors_when_spawn_fails(self) -> None:
        with (
            patch.object(benchmark.pty, "openpty", return_value=(42, 43)),
            patch.object(benchmark, "set_pty_size"),
            patch.object(benchmark.termios, "tcgetattr", side_effect=OSError),
            patch.object(benchmark.subprocess, "Popen", side_effect=FileNotFoundError("missing")),
            patch.object(benchmark.os, "close") as close_fd,
        ):
            with self.assertRaisesRegex(FileNotFoundError, "missing"):
                benchmark.TuiSession(["missing"])
            self.assertEqual({call.args[0] for call in close_fd.call_args_list}, {42, 43})
            self.assertEqual(close_fd.call_count, 2)

    def test_close_reaps_child_after_kill(self) -> None:
        session = benchmark.TuiSession.__new__(benchmark.TuiSession)
        session.master = 42
        session.send = Mock()
        session.proc = Mock()
        session.proc.poll.return_value = None
        timeout = benchmark.subprocess.TimeoutExpired("fixture", 2)
        session.proc.wait.side_effect = [timeout, timeout, -9]
        with patch.object(benchmark.os, "close") as close_fd:
            session.close()
        session.proc.kill.assert_called_once_with()
        self.assertEqual(session.proc.wait.call_count, 3)
        close_fd.assert_called_once_with(session.master)

    def test_readiness_error_survives_a_failed_cleanup_log_write(self) -> None:
        with (
            patch.object(benchmark, "reset_provider_cli"),
            patch.object(benchmark, "TuiSession") as sessions,
            patch.object(benchmark, "log", side_effect=[None, BrokenPipeError("closed stderr")]),
        ):
            session = sessions.return_value
            session.wait_for.side_effect = TimeoutError("home did not load")
            session.close.side_effect = OSError("cleanup failed")
            with self.assertRaisesRegex(benchmark.BenchmarkAbort, "home did not load"):
                benchmark.benchmark_tui(
                    benchmark.Metrics(), Path("fixture"), None,
                    iterations=1, warmup=0, sessions_per_app=1,
                    operation_set=benchmark.OPERATION_SET_CI_BLOCKING,
                    fail_fast=True,
                )


    def test_post_start_cleanup_failure_enters_operation_failure_metrics(self) -> None:
        for operation in ("startup_interactive", "open_usage"):
            for fail_fast in (False, True):
                with self.subTest(operation=operation, fail_fast=fail_fast):
                    with (
                        patch.object(benchmark, "reset_provider_cli"),
                        patch.object(benchmark, "TuiSession") as sessions,
                        patch.object(benchmark, "tui_goto", return_value=(0, 10.0)),
                        patch.object(
                            benchmark, "operation_enabled",
                            side_effect=lambda operation_set, surface, name: name == operation,
                        ),
                    ):
                        sessions.return_value.close.side_effect = benchmark.subprocess.TimeoutExpired("fixture", 2)
                        metrics = benchmark.Metrics()
                        if fail_fast:
                            with self.assertRaisesRegex(benchmark.BenchmarkAbort, "timed out"):
                                benchmark.benchmark_tui(
                                    metrics, Path("fixture"), None, 1, 0, 1,
                                    benchmark.OPERATION_SET_CI_BLOCKING, fail_fast,
                                )
                        else:
                            benchmark.benchmark_tui(
                                metrics, Path("fixture"), None, 1, 0, 1,
                                benchmark.OPERATION_SET_CI_BLOCKING, fail_fast,
                            )
                        self.assertEqual(len(metrics.summaries()), 1 if fail_fast else 2)
                        for row in metrics.summaries():
                            self.assertEqual(row["operation"], operation)
                            self.assertEqual(row["failures"], 1)
                            self.assertEqual(row["samples"], 0)


if __name__ == "__main__":
    unittest.main()
