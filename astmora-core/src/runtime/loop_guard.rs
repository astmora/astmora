use std::collections::{hash_map::DefaultHasher, BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};

use serde_json::Value;

const DEFAULT_REPEAT_THRESHOLD: usize = 3;
const DEFAULT_ERROR_STREAK_THRESHOLD: usize = 4;
const WINDOW_ROUNDS: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoopGuardAction {
    Continue,
    WarnAndNudge {
        reason: String,
        repeat_count: usize,
        nudge_prompt: String,
    },
    BreakCircuit {
        reason: String,
        repeat_count: usize,
    },
}

/// Deterministic doom-loop detector tracking repeated identical tool calls and consecutive
/// all-failing tool rounds across a sliding window.
pub struct DoomLoopDetector {
    repeat_threshold: usize,
    error_streak_threshold: usize,
    window: VecDeque<Vec<(String, u64)>>,
    consecutive_error_rounds: usize,
    clean_rounds_since_nudge: usize,
    nudges: u8,
}

impl DoomLoopDetector {
    pub fn from_env() -> Self {
        let repeat_threshold = std::env::var("ASTMORA_DOOM_LOOP_THRESHOLD")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(DEFAULT_REPEAT_THRESHOLD);
        let error_streak_threshold = if repeat_threshold == 0 {
            0
        } else {
            DEFAULT_ERROR_STREAK_THRESHOLD
        };
        Self::new(repeat_threshold, error_streak_threshold)
    }

    pub fn new(repeat_threshold: usize, error_streak_threshold: usize) -> Self {
        Self {
            repeat_threshold,
            error_streak_threshold,
            window: VecDeque::with_capacity(WINDOW_ROUNDS + 1),
            consecutive_error_rounds: 0,
            clean_rounds_since_nudge: 0,
            nudges: 0,
        }
    }

    pub fn observe_round<'a, I>(&mut self, calls: I) -> LoopGuardAction
    where
        I: IntoIterator<Item = (&'a str, &'a Value, bool)>,
    {
        self.observe_round_with_outputs(
            calls
                .into_iter()
                .map(|(name, args, ok)| (name, args, ok, 0u64)),
        )
    }

    pub fn observe_round_with_outputs<'a, I>(&mut self, calls: I) -> LoopGuardAction
    where
        I: IntoIterator<Item = (&'a str, &'a Value, bool, u64)>,
    {
        if self.repeat_threshold == 0 && self.error_streak_threshold == 0 {
            return LoopGuardAction::Continue;
        }

        let mut unique_round_sigs: Vec<(String, u64)> = Vec::new();
        let mut seen_in_round: HashSet<(String, u64)> = HashSet::new();
        let mut any_call = false;
        let mut all_failed = true;

        for (name, args, ok, output_hash) in calls {
            any_call = true;
            if ok {
                all_failed = false;
            }
            let combined_hash = combine_call_signature(args, ok, output_hash);
            let sig = (name.to_owned(), combined_hash);
            if seen_in_round.insert(sig.clone()) {
                unique_round_sigs.push(sig);
            }
        }

        if !any_call {
            return LoopGuardAction::Continue;
        }

        if all_failed {
            self.consecutive_error_rounds += 1;
            self.clean_rounds_since_nudge = 0;
        } else {
            self.consecutive_error_rounds = 0;
            if self.nudges > 0 {
                self.clean_rounds_since_nudge += 1;
                // After 10 consecutive clean rounds, forgive an earlier recovered nudge so a
                // long marathon coding session doesn't hard-break on an unrelated issue later.
                if self.clean_rounds_since_nudge >= 10 {
                    self.nudges = 0;
                    self.clean_rounds_since_nudge = 0;
                }
            }
        }

        self.window.push_back(unique_round_sigs);
        while self.window.len() > WINDOW_ROUNDS {
            self.window.pop_front();
        }

        let mut counts: HashMap<(&str, u64), usize> = HashMap::new();
        let mut max_repeat: Option<(&str, usize)> = None;
        for round in &self.window {
            for (name, hash) in round {
                let c = counts.entry((name.as_str(), *hash)).or_insert(0);
                *c += 1;
                if max_repeat.is_none_or(|(_, best)| *c > best) {
                    max_repeat = Some((name.as_str(), *c));
                }
            }
        }

        let trigger = if self.repeat_threshold > 0
            && max_repeat.is_some_and(|(_, cnt)| cnt >= self.repeat_threshold)
        {
            let (name, cnt) = max_repeat.expect("checked above");
            Some((
                format!("identical `{name}` tool call repeated {cnt} times within last {WINDOW_ROUNDS} rounds"),
                cnt,
            ))
        } else if self.error_streak_threshold > 0
            && self.consecutive_error_rounds >= self.error_streak_threshold
        {
            let streak = self.consecutive_error_rounds;
            Some((
                format!("{streak} consecutive tool rounds failed without progress"),
                streak,
            ))
        } else {
            None
        };

        let Some((reason, repeat_count)) = trigger else {
            return LoopGuardAction::Continue;
        };

        if self.nudges == 0 {
            self.nudges = 1;
            self.window.clear();
            self.consecutive_error_rounds = 0;
            LoopGuardAction::WarnAndNudge {
                nudge_prompt: format!(
                    "[System loop-guard] Detected repeated tool loop ({reason}). Do NOT repeat the same failing or identical tool call. Step back, re-examine the error/context, and either try a genuinely different approach or concisely report the blocker."
                ),
                reason,
                repeat_count,
            }
        } else {
            LoopGuardAction::BreakCircuit {
                reason,
                repeat_count,
            }
        }
    }
}

pub fn hash_output_text(text: &str) -> u64 {
    // Normalize only volatile ISO-like timestamps (`2026-12-30T02:19:16`) and sub-second
    // float timings (`0.14s` / `123ms`), while keeping plain integers (`line 1` vs `line 2`)
    // distinct so genuine incremental output changes never false-positive loop guard.
    let mut hasher = DefaultHasher::new();
    for tok in text.split_whitespace() {
        let is_iso_ts = tok.len() >= 19
            && tok.as_bytes().get(4) == Some(&b'-')
            && tok.as_bytes().get(7) == Some(&b'-')
            && matches!(tok.as_bytes().get(10), Some(b'T' | b' '));
        let is_float_dur = (tok.ends_with('s') || tok.ends_with("ms"))
            && tok.contains('.')
            && tok
                .trim_end_matches("ms")
                .trim_end_matches('s')
                .chars()
                .all(|c| c.is_ascii_digit() || c == '.');
        if is_iso_ts {
            "<TS>".hash(&mut hasher);
        } else if is_float_dur {
            "<DUR>".hash(&mut hasher);
        } else {
            tok.hash(&mut hasher);
        }
        ' '.hash(&mut hasher);
    }
    hasher.finish()
}

fn combine_call_signature(args: &Value, ok: bool, output_hash: u64) -> u64 {
    let mut hasher = DefaultHasher::new();
    canonical_value_hash(args).hash(&mut hasher);
    ok.hash(&mut hasher);
    output_hash.hash(&mut hasher);
    hasher.finish()
}

fn canonical_value_hash(val: &Value) -> u64 {
    let mut hasher = DefaultHasher::new();
    hash_value(val, &mut hasher);
    hasher.finish()
}

fn hash_value(val: &Value, hasher: &mut DefaultHasher) {
    match val {
        Value::Null => 0u8.hash(hasher),
        Value::Bool(b) => {
            1u8.hash(hasher);
            b.hash(hasher);
        }
        Value::Number(n) => {
            2u8.hash(hasher);
            n.to_string().hash(hasher);
        }
        Value::String(s) => {
            3u8.hash(hasher);
            s.hash(hasher);
        }
        Value::Array(arr) => {
            4u8.hash(hasher);
            arr.len().hash(hasher);
            for item in arr {
                hash_value(item, hasher);
            }
        }
        Value::Object(map) => {
            5u8.hash(hasher);
            let sorted: BTreeMap<&str, &Value> = map.iter().map(|(k, v)| (k.as_str(), v)).collect();
            sorted.len().hash(hasher);
            for (k, v) in sorted {
                k.hash(hasher);
                hash_value(v, hasher);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn warns_once_then_breaks_circuit_on_repeated_identical_calls() {
        let mut guard = DoomLoopDetector::new(3, 4);
        let a1 = json!({ "path": "src/lib.rs", "start_line": 1 });
        let a2 = json!({ "start_line": 1, "path": "src/lib.rs" });

        assert_eq!(
            guard.observe_round([("read", &a1, true)]),
            LoopGuardAction::Continue
        );
        assert_eq!(
            guard.observe_round([("read", &a2, true)]),
            LoopGuardAction::Continue
        );
        match guard.observe_round([("read", &a1, true)]) {
            LoopGuardAction::WarnAndNudge { repeat_count, .. } => assert_eq!(repeat_count, 3),
            other => panic!("expected WarnAndNudge, got {other:?}"),
        }

        // Second streak breaks the circuit.
        assert_eq!(
            guard.observe_round([("read", &a1, true)]),
            LoopGuardAction::Continue
        );
        assert_eq!(
            guard.observe_round([("read", &a1, true)]),
            LoopGuardAction::Continue
        );
        match guard.observe_round([("read", &a1, true)]) {
            LoopGuardAction::BreakCircuit { repeat_count, .. } => assert_eq!(repeat_count, 3),
            other => panic!("expected BreakCircuit, got {other:?}"),
        }
    }

    #[test]
    fn consecutive_error_streak_triggers_even_with_varying_args() {
        let mut guard = DoomLoopDetector::new(5, 3);
        for i in 0..2 {
            let args = json!({ "command": format!("test-{i}") });
            assert_eq!(
                guard.observe_round([("bash", &args, false)]),
                LoopGuardAction::Continue
            );
        }
        let args = json!({ "command": "test-2" });
        assert!(matches!(
            guard.observe_round([("bash", &args, false)]),
            LoopGuardAction::WarnAndNudge {
                repeat_count: 3,
                ..
            }
        ));
    }

    #[test]
    fn changed_output_does_not_false_positive_loop_guard() {
        let mut guard = DoomLoopDetector::new(3, 4);
        let read_args = json!({ "path": "src/math.rs" });

        // Reading after edits changes output hash -> should NOT trigger loop warning.
        assert_eq!(
            guard.observe_round_with_outputs([("read", &read_args, true, hash_output_text("v1"))]),
            LoopGuardAction::Continue
        );
        assert_eq!(
            guard.observe_round_with_outputs([("read", &read_args, true, hash_output_text("v2"))]),
            LoopGuardAction::Continue
        );
        assert_eq!(
            guard.observe_round_with_outputs([("read", &read_args, true, hash_output_text("v3"))]),
            LoopGuardAction::Continue
        );

        // Repeating the exact same call returning identical output 3 times DOES trigger WarnAndNudge.
        let same_hash = hash_output_text("unchanged");
        assert_eq!(
            guard.observe_round_with_outputs([("read", &read_args, true, same_hash)]),
            LoopGuardAction::Continue
        );
        assert_eq!(
            guard.observe_round_with_outputs([("read", &read_args, true, same_hash)]),
            LoopGuardAction::Continue
        );
        assert!(matches!(
            guard.observe_round_with_outputs([("read", &read_args, true, same_hash)]),
            LoopGuardAction::WarnAndNudge {
                repeat_count: 3,
                ..
            }
        ));
    }

    #[test]
    fn hash_output_normalizes_timestamps_and_durations_only() {
        assert_eq!(
            hash_output_text("2026-12-30T02:19:16Z test failed in 0.14s"),
            hash_output_text("2026-12-30T02:20:01Z test failed in 0.89s")
        );
        assert_ne!(hash_output_text("v1"), hash_output_text("v2"));
        assert_ne!(hash_output_text("line 1"), hash_output_text("line 2"));
    }

    #[test]
    fn clean_rounds_decay_recovered_nudge_budget() {
        let mut guard = DoomLoopDetector::new(3, 4);
        let a1 = json!({ "path": "a.rs" });
        let h = hash_output_text("same");
        assert_eq!(guard.observe_round_with_outputs([("read", &a1, true, h)]), LoopGuardAction::Continue);
        assert_eq!(guard.observe_round_with_outputs([("read", &a1, true, h)]), LoopGuardAction::Continue);
        assert!(matches!(
            guard.observe_round_with_outputs([("read", &a1, true, h)]),
            LoopGuardAction::WarnAndNudge { .. }
        ));
        // 10 distinct clean rounds reset the nudge counter.
        for i in 0..10 {
            let arg = json!({ "path": format!("file_{i}.rs") });
            assert_eq!(
                guard.observe_round_with_outputs([("read", &arg, true, hash_output_text(&format!("ok_{i}")))]),
                LoopGuardAction::Continue
            );
        }
        // A fresh loop much later should warn again instead of immediately hard-breaking.
        let a2 = json!({ "path": "b.rs" });
        assert_eq!(guard.observe_round_with_outputs([("read", &a2, true, h)]), LoopGuardAction::Continue);
        assert_eq!(guard.observe_round_with_outputs([("read", &a2, true, h)]), LoopGuardAction::Continue);
        assert!(matches!(
            guard.observe_round_with_outputs([("read", &a2, true, h)]),
            LoopGuardAction::WarnAndNudge { .. }
        ));
    }
}
