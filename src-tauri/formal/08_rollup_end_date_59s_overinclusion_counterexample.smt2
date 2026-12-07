; Source: src-tauri/src/services/usage_stats.rs::compute_rollup_date_bounds (lines 496-508)
; Expected: sat (COUNTEREXAMPLE)
; Shows end_ts with hour == 23 && minute == 59 (e.g. 23:59:00 = 86340s) sets
; rollup end_date inclusive of the full day (through 23:59:59 = 86399s),
; over-including events occurring strictly after end_ts.

(set-logic QF_LIA)

(declare-const end_hour Int)
(declare-const end_min Int)
(declare-const end_sec Int)
(declare-const event_sec Int)

(define-fun end_tod () Int (+ (* end_hour 3600) (+ (* end_min 60) end_sec)))
(define-fun included_in_end_day_rollup () Bool
  (and (= end_hour 23) (= end_min 59)))

(assert (and (<= 0 end_hour) (<= end_hour 23)))
(assert (and (<= 0 end_min) (<= end_min 59)))
(assert (and (<= 0 end_sec) (<= end_sec 59)))
(assert (and (<= 0 event_sec) (<= event_sec 86399)))

; Event occurs strictly after end_tod on the same calendar day, yet rollup includes the full day
(assert included_in_end_day_rollup)
(assert (> event_sec end_tod))

(check-sat)
(get-model)
