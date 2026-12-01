import unittest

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
