; Source: src-tauri/src/proxy/thinking_budget_rectifier.rs::rectify_thinking_budget
; Expected: unsat (PROVEN)
; Proves: For any non-adaptive thinking request, after rectify_thinking_budget runs,
; budget_tokens == 32000 >= 1024 and max_tokens > budget_tokens (Anthropic API invariant).

(set-logic QF_LIA)

(declare-const is_adaptive Bool)
(declare-const has_max_tokens Bool)
(declare-const in_max_tokens Int)

(define-const MAX_THINKING_BUDGET Int 32000)
(define-const MAX_TOKENS_VALUE Int 64000)
(define-const MIN_MAX_TOKENS_FOR_BUDGET Int 32001)

(define-fun out_budget () Int MAX_THINKING_BUDGET)
(define-fun out_max_tokens () Int
  (ite (or (not has_max_tokens) (< in_max_tokens MIN_MAX_TOKENS_FOR_BUDGET))
       MAX_TOKENS_VALUE
       in_max_tokens))

(assert (not is_adaptive))
(assert (>= in_max_tokens 0))

; Negation of invariant: out_budget >= 1024 AND out_budget < out_max_tokens
(assert (not (and (>= out_budget 1024)
                  (< out_budget out_max_tokens))))

(check-sat)
