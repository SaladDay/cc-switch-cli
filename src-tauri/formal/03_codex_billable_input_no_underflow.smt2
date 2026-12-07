; Source: src-tauri/src/proxy/usage/parser.rs::from_codex_response_adjusted (lines 524-526)
; Expected: unsat (PROVEN)
; Proves: Double saturating_sub of cache_read and cache_write yields 0 <= billable <= input
; and conserves partitioned input tokens when cache buckets do not exceed input.

(set-logic QF_LIA)

(declare-const raw_input Int)
(declare-const cache_read Int)
(declare-const cache_write Int)

(define-fun sat_sub ((a Int) (b Int)) Int
  (ite (>= a b) (- a b) 0))

(define-fun min2 ((a Int) (b Int)) Int
  (ite (<= a b) a b))

(define-fun billable () Int
  (sat_sub (sat_sub raw_input cache_read) cache_write))

(assert (>= raw_input 0))
(assert (>= cache_read 0))
(assert (>= cache_write 0))

; Negation of: 0 <= billable <= raw_input AND billable + min(raw_input, cache_read + cache_write) == raw_input
(assert (not (and (>= billable 0)
                  (<= billable raw_input)
                  (= (+ billable (min2 raw_input (+ cache_read cache_write)))
                     raw_input))))

(check-sat)
