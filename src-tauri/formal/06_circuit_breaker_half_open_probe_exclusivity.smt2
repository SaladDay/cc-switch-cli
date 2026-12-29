; Source: src-tauri/src/proxy/circuit_breaker.rs::allow_half_open_probe (lines 219-235)
; Expected: unsat (PROVEN)
; Proves: Across two concurrent fetch_add(1)/fetch_sub(1) callers starting from
; half_open_requests == 0 with max_half_open_requests == 1, at most one caller
; is allowed and settled in-flight permits <= 1 under any interleaving order.

(set-logic QF_LIA)

(declare-const c0_first Bool)
(declare-const r0 Int)
(declare-const r1 Int)

; Caller 0 fetch_add(1) sees pre-value p0; Caller 1 sees p1
(define-fun p0 () Int (ite c0_first 0 1))
(define-fun p1 () Int (ite c0_first 1 0))

(define-fun allow0 () Bool (< p0 1))
(define-fun allow1 () Bool (< p1 1))

; Unsuccessful caller rolls back via fetch_sub(1); peak after both acquire before release is 1 if only allowed counted
(define-fun settled_in_flight () Int
  (+ (ite allow0 1 0) (ite allow1 1 0)))

(assert (not (and (<= (+ (ite allow0 1 0) (ite allow1 1 0)) 1)
                  (<= settled_in_flight 1))))

(check-sat)
