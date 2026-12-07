; Source: src-tauri/src/database/dao/failover.rs::reject_emptying_active_failover_queue (lines 20-68)
; Expected: unsat (PROVEN)
; Proves: When auto_failover_enabled is true and queued_count >= 1, neither
; remove_from_failover_queue nor clear_failover_queue can transition to queued_count' == 0.

(set-logic QF_LIA)

(declare-const auto_failover Bool)
(declare-const queued_count Int)
(declare-const is_clear Bool)
(declare-const target_in_queue Bool)

(define-fun guard_allows () Bool
  (ite (not auto_failover)
       true
       (ite is_clear
            false
            (not (and target_in_queue (<= queued_count 1))))))

(define-fun next_queued_count () Int
  (ite (not guard_allows)
       queued_count
       (ite is_clear
            0
            (ite target_in_queue (- queued_count 1) queued_count))))

(assert auto_failover)
(assert (>= queued_count 1))

; Negation of preservation invariant: next_queued_count >= 1
(assert (< next_queued_count 1))

(check-sat)
