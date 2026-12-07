//! Formal SMT-LIB2 invariant verification harness backed by Z3.

use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExpectedVerdict {
    Unsat,
    Sat,
}

struct FormalSpec {
    file: &'static str,
    expected: ExpectedVerdict,
}

const SPECS: &[FormalSpec] = &[
    FormalSpec {
        file: "01_thinking_budget_rectified_bound.smt2",
        expected: ExpectedVerdict::Unsat,
    },
    FormalSpec {
        file: "02_thinking_budget_adaptive_counterexample.smt2",
        expected: ExpectedVerdict::Sat,
    },
    FormalSpec {
        file: "03_codex_billable_input_no_underflow.smt2",
        expected: ExpectedVerdict::Unsat,
    },
    FormalSpec {
        file: "04_cost_calculator_negative_multiplier_counterexample.smt2",
        expected: ExpectedVerdict::Sat,
    },
    FormalSpec {
        file: "05_cost_calculator_monotone_under_nonneg_precondition.smt2",
        expected: ExpectedVerdict::Unsat,
    },
    FormalSpec {
        file: "06_circuit_breaker_half_open_probe_exclusivity.smt2",
        expected: ExpectedVerdict::Unsat,
    },
    FormalSpec {
        file: "07_circuit_breaker_open_state_failure_counter_leak.smt2",
        expected: ExpectedVerdict::Sat,
    },
    FormalSpec {
        file: "08_rollup_end_date_59s_overinclusion_counterexample.smt2",
        expected: ExpectedVerdict::Sat,
    },
    FormalSpec {
        file: "09_failover_active_queue_non_empty_preservation.smt2",
        expected: ExpectedVerdict::Unsat,
    },
    FormalSpec {
        file: "10_usage_dedup_window_false_suppression_counterexample.smt2",
        expected: ExpectedVerdict::Sat,
    },
];

fn formal_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("formal")
}

fn find_z3_binary() -> Option<PathBuf> {
    for candidate in [
        "z3",
        "/opt/homebrew/bin/z3",
        "/usr/local/bin/z3",
        "/usr/bin/z3",
    ] {
        if Command::new(candidate)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return Some(PathBuf::from(candidate));
        }
    }
    None
}

#[test]
fn smt_specifications_structure_is_complete() {
    let dir = formal_dir();
    assert!(dir.is_dir(), "missing formal dir: {}", dir.display());
    for spec in SPECS {
        let path = dir.join(spec.file);
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        assert!(
            text.contains("(check-sat)"),
            "{} missing (check-sat)",
            spec.file
        );
        if spec.expected == ExpectedVerdict::Sat {
            assert!(
                text.contains("(get-model)"),
                "{} expected sat counterexample must include (get-model)",
                spec.file
            );
        }
    }
}

#[test]
fn z3_verifies_all_ten_smt_invariants() {
    let require_z3 = std::env::var("CC_SWITCH_REQUIRE_Z3").ok().as_deref() == Some("1");
    let Some(z3) = find_z3_binary() else {
        if require_z3 {
            panic!("CC_SWITCH_REQUIRE_Z3=1 is set, but `z3` binary was not found");
        }
        eprintln!(
            "skipping Z3 SMT-LIB2 solver check: `z3` binary not installed and CC_SWITCH_REQUIRE_Z3!=1"
        );
        return;
    };

    let dir = formal_dir();
    for spec in SPECS {
        let path = dir.join(spec.file);
        let out = Command::new(&z3)
            .arg(&path)
            .output()
            .unwrap_or_else(|e| panic!("failed to execute {} on {}: {e}", z3.display(), spec.file));
        assert!(
            out.status.success(),
            "z3 exited with {} on {}: stderr={}",
            out.status,
            spec.file,
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        let verdict = stdout.lines().next().map(str::trim).unwrap_or("");
        match spec.expected {
            ExpectedVerdict::Unsat => {
                assert_eq!(
                    verdict, "unsat",
                    "{}: expected unsat, got:\n{stdout}",
                    spec.file
                );
            }
            ExpectedVerdict::Sat => {
                assert_eq!(
                    verdict, "sat",
                    "{}: expected sat, got:\n{stdout}",
                    spec.file
                );
                assert!(
                    stdout.contains("define-fun"),
                    "{}: expected Z3 counterexample model, got:\n{stdout}",
                    spec.file
                );
            }
        }
    }
}
