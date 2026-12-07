; Source: src-tauri/src/proxy/usage/calculator.rs::CostCalculator::calculate_with_cache_semantics
; Expected: unsat (PROVEN)
; Proves: When pricing rates >= 0 and 0 <= m1 <= m2, 0 <= total_cost(m1) <= total_cost(m2).

(set-logic QF_NRA)

(declare-const billable_input Real)
(declare-const output Real)
(declare-const cache_read Real)
(declare-const cache_write Real)

(declare-const price_in Real)
(declare-const price_out Real)
(declare-const price_cr Real)
(declare-const price_cw Real)
(declare-const m1 Real)
(declare-const m2 Real)

(define-fun base_total () Real
  (/ (+ (* billable_input price_in)
        (* output price_out)
        (* cache_read price_cr)
        (* cache_write price_cw))
     1000000.0))

(define-fun total_1 () Real (* base_total m1))
(define-fun total_2 () Real (* base_total m2))

(assert (>= billable_input 0.0))
(assert (>= output 0.0))
(assert (>= cache_read 0.0))
(assert (>= cache_write 0.0))
(assert (>= price_in 0.0))
(assert (>= price_out 0.0))
(assert (>= price_cr 0.0))
(assert (>= price_cw 0.0))
(assert (<= 0.0 m1))
(assert (<= m1 m2))

(assert (not (and (<= 0.0 total_1)
                  (<= total_1 total_2))))

(check-sat)
