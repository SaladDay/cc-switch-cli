import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from check_benchmark_thresholds import THRESHOLDS, check_thresholds


def valid_result():
    return {
        "environment": {"mode": "sandbox"},
        "operationSet": "ci-blocking",
        "iterations": 1,
        "summaries": [
            {
                "surface": threshold.surface,
                "app": threshold.app,
                "operation": threshold.operation,
                "samples": 1,
                "failures": 0,
                "median_ms": 10.0,
                "p95_ms": 10.0,
            }
            for threshold in THRESHOLDS
        ],
    }


class ThresholdValidationTests(unittest.TestCase):
    def test_valid_report_passes(self):
        _, failures = check_thresholds(valid_result())
        self.assertEqual(failures, [])

    def test_rejects_boolean_sample_counts(self):
        for field, value in (("samples", True), ("failures", False)):
            with self.subTest(field=field):
                result = valid_result()
                result["summaries"][0][field] = value
                rows, failures = check_thresholds(result)
                self.assertEqual(rows[0]["status"], "fail")
                self.assertTrue(failures)
        result = valid_result()
        result["iterations"] = True
        _, failures = check_thresholds(result)
        self.assertTrue(failures)

    def test_rejects_nonfinite_or_negative_durations(self):
        for value in (True, float("nan"), float("inf"), float("-inf"), -1):
            with self.subTest(value=value):
                result = valid_result()
                result["summaries"][0]["median_ms"] = value
                rows, failures = check_thresholds(result)
                self.assertEqual(rows[0]["status"], "fail")
                self.assertTrue(failures)

    def test_malformed_rows_report_failures_without_aborting(self):
        result = valid_result()
        result["summaries"][0]["operation"] = ["not", "a string"]
        result["summaries"][1]["failures"] = 1
        result["summaries"][1]["failure_messages"] = {"message": "failed"}
        rows, failures = check_thresholds(result)
        self.assertEqual(rows[0]["status"], "missing")
        self.assertEqual(rows[1]["status"], "fail")
        self.assertTrue(failures)

    def test_invalid_top_level_or_environment_reports_a_failure(self):
        _, failures = check_thresholds([])
        self.assertEqual(failures, ["benchmark JSON must be an object"])
        result = valid_result()
        result["environment"] = None
        _, failures = check_thresholds(result)
        self.assertTrue(failures)

    def test_large_integer_above_limit_reports_a_failure(self):
        result = valid_result()
        result["summaries"][0]["p95_ms"] = 10**400
        rows, failures = check_thresholds(result)
        self.assertEqual(rows[0]["status"], "fail")
        self.assertTrue(failures)

    def assert_cli_summaries(self, surface, encoding, console_text, file_text):
        result = valid_result()
        result["summaries"][0]["surface"] = surface
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            artifact = root / "result.json"
            output = root / "summary.md"
            step_summary = root / "step-summary.md"
            artifact.write_text(json.dumps(result), encoding="utf-8")
            process = subprocess.run(
                [
                    sys.executable, str(Path(__file__).with_name("check_benchmark_thresholds.py")),
                    str(artifact), "--summary-output", str(output),
                ],
                env={**os.environ, "GITHUB_STEP_SUMMARY": str(step_summary), "PYTHONIOENCODING": encoding},
                text=True, capture_output=True, check=False,
            )
            self.assertEqual(process.returncode, 1)
            self.assertNotIn("Traceback", process.stderr)
            self.assertIn(console_text, process.stdout)
            for summary in (output, step_summary):
                self.assertIn(file_text, summary.read_text(encoding="utf-8"))

    def test_cli_writes_summaries_for_unpaired_unicode(self):
        self.assert_cli_summaries("\ud800", "utf-8:strict", r"\ud800", r"\ud800")

    def test_cli_files_keep_unicode_with_ascii_console(self):
        self.assert_cli_summaries("未知", "ascii:strict", r"\u672a\u77e5", "未知")

    def test_optional_failure_messages_must_be_strings(self):
        for value in ({}, [False]):
            with self.subTest(value=value):
                result = valid_result()
                result["summaries"][0]["failure_messages"] = value
                rows, failures = check_thresholds(result)
                self.assertEqual(rows[0]["status"], "fail")
                self.assertTrue(any("failure_messages" in error for error in failures))
