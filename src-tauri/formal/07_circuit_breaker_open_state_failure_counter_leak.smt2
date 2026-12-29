; Source: src-tauri/src/proxy/circuit_breaker.rs::record_failure & transition_to_open (lines 159-195, 256-261)
; Expected: sat (COUNTEREXAMPLE)
; Finds a counterexample where CircuitBreaker transitions to Open (resetting
; consecutive_failures = 0) and then a late in-flight record_failure runs while
; state == Open, leaving state == Open with consecutive_failures > 0.

(set-logic QF_LIA)

; State encoding: 0 = Closed, 1 = Open, 2 = HalfOpen
(declare-const state0 Int)
(declare-const consec_fail0 Int)
(declare-const total0 Int)
(declare-const failed0 Int)

; Transition to Open resets consecutive_failures = 0
(define-fun state1 () Int 1)
(define-fun consec_fail1 () Int 0)

; A subsequent record_failure while state == Open unconditionally increments
; consecutive_failures, total_requests, and failed_requests before matching state
(define-fun consec_fail2 () Int (+ consec_fail1 1))
(define-fun total2 () Int (+ total0 1))
(define-fun failed2 () Int (+ failed0 1))
(define-fun state2 () Int state1)

(assert (= state0 0))
(assert (>= total0 0))
(assert (>= failed0 0))

; Implicit invariant violation: in Open state, consecutive_failures must stay 0
(assert (= state2 1))
(assert (> consec_fail2 0))

(check-sat)
(get-model)
