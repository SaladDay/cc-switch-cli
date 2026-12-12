; Source: src-tauri/src/proxy/thinking_budget_rectifier.rs::rectify_thinking_budget (lines 48-54)
; Expected: sat (COUNTEREXAMPLE)
; Finds a concrete adaptive-thinking input where early return leaves
; budget_tokens >= max_tokens untouched.

(set-logic QF_LIA)

(declare-const is_adaptive Bool)
(declare-const has_max_tokens Bool)
(declare-const in_max_tokens Int)
(declare-const in_budget Int)

(define-const MAX_THINKING_BUDGET Int 32000)
(define-const MAX_TOKENS_VALUE Int 64000)
(define-const MIN_MAX_TOKENS_FOR_BUDGET Int 32001)

(define-fun out_budget () Int
  (ite is_adaptive in_budget MAX_THINKING_BUDGET))

(define-fun out_max_tokens () Int
  (ite is_adaptive
       in_max_tokens
       (ite (or (not has_max_tokens) (< in_max_tokens MIN_MAX_TOKENS_FOR_BUDGET))
            MAX_TOKENS_VALUE
            in_max_tokens)))

(assert is_adaptive)
(assert has_max_tokens)
(assert (> in_max_tokens 0))
(assert (>= in_budget 1024))

; Violate out_budget < out_max_tokens
(assert (>= out_budget out_max_tokens))

(check-sat)
(get-model)
