; Source: src-tauri/src/proxy/usage/calculator.rs::CostCalculator::calculate_with_cache_semantics (lines 80-119)
; Expected: sat (COUNTEREXAMPLE)
; Shows CostCalculator does not guard against negative cost_multiplier, allowing
; total_cost < 0 even when all token counts and pricing rates are non-negative.

(set-logic QF_NRA)

(declare-const billable_input Real)
(declare-const output Real)
(declare-const cache_read Real)
(declare-const cache_write Real)

(declare-const price_in Real)
(declare-const price_out Real)
(declare-const price_cr Real)
(declare-const price_cw Real)
(declare-const cost_multiplier Real)

(define-fun base_total () Real
  (/ (+ (* billable_input price_in)
        (* output price_out)
        (* cache_read price_cr)
        (* cache_write price_cw))
     1000000.0))

(define-fun total_cost () Real
  (* base_total cost_multiplier))

(assert (>= billable_input 0.0))
(assert (>= output 0.0))
(assert (>= cache_read 0.0))
(assert (>= cache_write 0.0))
(assert (> price_in 0.0))
(assert (>= price_out 0.0))
(assert (>= price_cr 0.0))
(assert (>= price_cw 0.0))
(assert (> billable_input 0.0))

; Seek concrete violation of total_cost >= 0 when cost_multiplier is unconstrained
(assert (< total_cost 0.0))

(check-sat)
(get-model)
