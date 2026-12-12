; Source: src-tauri/src/services/usage_stats.rs::effective_usage_log_filter (lines 228, 301-325)
; Expected: sat (COUNTEREXAMPLE)
; Demonstrates a distinct second Codex session request within +/- 600s and identical
; (input, output, cache_read, model) gets falsely suppressed as a duplicate even when
; cache_creation_tokens differs (since session.cache_creation_tokens == 0 is wildcarded).

(set-logic QF_LIA)

(declare-const t_proxy Int)
(declare-const t_session Int)
(declare-const same_app Bool)
(declare-const proxy_status Int)
(declare-const in_p Int)
(declare-const out_p Int)
(declare-const cr_p Int)
(declare-const cw_p Int)
(declare-const in_s Int)
(declare-const out_s Int)
(declare-const cr_s Int)
(declare-const cw_s Int)
(declare-const is_codex_session Bool)
(declare-const same_model Bool)

(define-const DEDUP_WINDOW Int 600)

(define-fun suppressed () Bool
  (and is_codex_session
       same_app
       same_model
       (>= proxy_status 200)
       (< proxy_status 300)
       (= in_p in_s)
       (= out_p out_s)
       (= cr_p cr_s)
       (or (= cw_p cw_s) (and (= cw_s 0) is_codex_session))
       (>= t_proxy (- t_session DEDUP_WINDOW))
       (<= t_proxy (+ t_session DEDUP_WINDOW))))

(assert is_codex_session)
(assert same_app)
(assert same_model)
(assert (= proxy_status 200))
(assert (>= in_p 1))
(assert (>= t_proxy 1700000000))
(assert (>= t_session 1700000000))

; Two distinct transactions (different timestamps and different cache_creation_tokens)
(assert (not (= t_proxy t_session)))
(assert (not (= cw_p cw_s)))
(assert suppressed)

(check-sat)
(get-model)
