//! Derived timing and throughput metrics for one assistant run.
//!
//! Token counts remain owned by the native usage ledger. This tracker only
//! derives timing, speed, and rolling throughput from observed lifecycle data.

#![allow(clippy::cast_precision_loss)]

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use work_core::{MessageBlock, RunPhase, Usage};

const ROLLING_WINDOW: Duration = Duration::from_secs(60);
const LIVE_SPEED_WINDOW: Duration = Duration::from_secs(5);
const ESTIMATED_CHARS_PER_TOKEN: f64 = 4.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunStatsSnapshot {
    pub running: bool,
    pub ttft_ms: Option<f64>,
    pub latency_ms: Option<f64>,
    pub output_tps: Option<f64>,
    pub output_tps_estimated: bool,
    pub rolling_tpm: Option<f64>,
    pub output_tokens: Option<f64>,
    pub reasoning_tokens: Option<f64>,
}

#[derive(Default)]
pub struct RunStatsTracker {
    session_id: Option<String>,
    started_at: Option<Instant>,
    first_output_at: Option<Instant>,
    last: RunStatsSnapshot,
    block_lengths: HashMap<String, usize>,
    completed: Vec<(Instant, u64)>,
    live_samples: Vec<(Instant, f64, bool)>,
    last_stream_output_tokens: Option<u64>,
}

impl RunStatsTracker {
    #[allow(clippy::too_many_arguments)]
    pub fn observe(
        &mut self,
        session_id: &str,
        event: &str,
        phase: &RunPhase,
        observed_at: Instant,
        blocks: &[MessageBlock],
        stream_output_tokens: Option<u64>,
        usage: Option<&Usage>,
    ) {
        if self.session_id.as_deref() != Some(session_id) {
            self.reset(session_id);
        }

        if matches!(event, "operation_accepted" | "agent_start") {
            self.begin(observed_at, blocks);
        }

        let active = !matches!(phase, RunPhase::Ready | RunPhase::Settled(_));
        if active && self.started_at.is_none() {
            self.begin(observed_at, blocks);
        }

        if active && self.started_at.is_some() {
            let exact_delta = stream_output_tokens.and_then(|current| {
                let previous = self.last_stream_output_tokens.replace(current).unwrap_or(0);
                current.checked_sub(previous).filter(|tokens| *tokens > 0)
            });
            let estimated_delta = exact_delta
                .is_none()
                .then(|| self.output_delta_chars(event, blocks) as f64 / ESTIMATED_CHARS_PER_TOKEN);
            if let Some(tokens) = exact_delta {
                self.first_output_at.get_or_insert(observed_at);
                self.live_samples.push((observed_at, tokens as f64, false));
            } else if estimated_delta.is_some_and(|tokens| tokens > 0.0) {
                self.first_output_at.get_or_insert(observed_at);
                self.live_samples
                    .push((observed_at, estimated_delta.unwrap_or_default(), true));
            }
            self.prune_live(observed_at);
            if let Some((speed, estimated)) = self.live_output_tps(observed_at) {
                self.last.output_tps = Some(speed);
                self.last.output_tps_estimated = estimated;
            }
        }

        if event == "message_end" {
            if let Some(usage) = usage {
                self.finish(observed_at, usage);
            }
        } else if event == "agent_settled" {
            if let Some(usage) = usage {
                self.finish(observed_at, usage);
            } else {
                self.last.running = false;
                self.started_at = None;
                self.first_output_at = None;
            }
        }

        self.remember_blocks(blocks);
        self.prune(observed_at);
        self.prune_live(observed_at);
        self.last.rolling_tpm = self.rolling_tpm();
        if active && self.started_at.is_some() {
            self.last.running = true;
        }
    }

    #[must_use]
    pub fn snapshot(&self) -> RunStatsSnapshot {
        self.last.clone()
    }

    fn reset(&mut self, session_id: &str) {
        *self = Self {
            session_id: Some(session_id.to_owned()),
            ..Self::default()
        };
    }

    fn begin(&mut self, observed_at: Instant, blocks: &[MessageBlock]) {
        self.started_at = Some(observed_at);
        self.first_output_at = None;
        self.block_lengths.clear();
        self.live_samples.clear();
        self.last_stream_output_tokens = None;
        self.remember_blocks(blocks);
        self.last.running = true;
        self.last.ttft_ms = None;
        self.last.latency_ms = None;
        self.last.output_tps = None;
        self.last.output_tps_estimated = false;
        self.last.output_tokens = None;
        self.last.reasoning_tokens = None;
    }

    fn finish(&mut self, observed_at: Instant, usage: &Usage) {
        let Some(started_at) = self.started_at.take() else {
            return;
        };
        let latency = observed_at.saturating_duration_since(started_at);
        let latency_ms = latency.as_secs_f64() * 1000.0;
        let ttft_ms = self
            .first_output_at
            .take()
            .map(|first| first.saturating_duration_since(started_at).as_secs_f64() * 1000.0);
        let output_tokens = usage.output_tokens.map(|value| value as f64);
        let output_tps = output_tokens.and_then(|output| {
            (latency.as_secs_f64() > 0.0).then_some(output / latency.as_secs_f64())
        });
        if let Some(total) = total_tokens(usage) {
            self.completed.push((observed_at, total));
        }
        self.last = RunStatsSnapshot {
            running: false,
            ttft_ms,
            latency_ms: Some(latency_ms),
            output_tps,
            output_tps_estimated: false,
            rolling_tpm: self.rolling_tpm(),
            output_tokens,
            reasoning_tokens: usage.reasoning_tokens.map(|value| value as f64),
        };
    }

    fn output_delta_chars(&self, event: &str, blocks: &[MessageBlock]) -> usize {
        let relevant = matches!(
            event,
            "message_update"
                | "message_end"
                | "tool_execution_start"
                | "tool_execution_update"
                | "tool_execution_end"
        );
        if !relevant {
            return 0;
        }
        blocks
            .iter()
            .filter(|block| {
                matches!(
                    block,
                    MessageBlock::Text { .. } | MessageBlock::Thinking { .. }
                )
            })
            .map(|block| {
                block_length(block)
                    .saturating_sub(self.block_lengths.get(block.id()).copied().unwrap_or(0))
            })
            .sum()
    }

    fn remember_blocks(&mut self, blocks: &[MessageBlock]) {
        self.block_lengths = blocks
            .iter()
            .map(|block| (block.id().to_owned(), block_length(block)))
            .collect();
    }

    fn prune(&mut self, now: Instant) {
        self.completed
            .retain(|(at, _)| now.saturating_duration_since(*at) <= ROLLING_WINDOW);
    }

    fn prune_live(&mut self, now: Instant) {
        self.live_samples
            .retain(|(at, _, _)| now.saturating_duration_since(*at) <= LIVE_SPEED_WINDOW);
    }

    fn live_output_tps(&self, now: Instant) -> Option<(f64, bool)> {
        let first = self.live_samples.first()?.0;
        let tokens = self
            .live_samples
            .iter()
            .map(|(_, tokens, _)| *tokens)
            .sum::<f64>();
        let estimated = self.live_samples.iter().any(|(_, _, estimated)| *estimated);
        let elapsed = now.saturating_duration_since(first).as_secs_f64().max(1.0);
        Some((tokens / elapsed, estimated))
    }

    fn rolling_tpm(&self) -> Option<f64> {
        (!self.completed.is_empty())
            .then(|| self.completed.iter().map(|(_, total)| *total as f64).sum())
    }
}

fn block_length(block: &MessageBlock) -> usize {
    match block {
        MessageBlock::PublicSummary { text, .. }
        | MessageBlock::Text { text, .. }
        | MessageBlock::Failure { detail: text, .. }
        | MessageBlock::Thinking { text, .. } => text.len(),
        MessageBlock::ToolCall {
            arguments, output, ..
        } => arguments.len() + output.len(),
    }
}

fn total_tokens(usage: &Usage) -> Option<u64> {
    usage.total_tokens.or_else(|| {
        usage
            .input_tokens
            .zip(usage.output_tokens)
            .map(|(input, output)| input.saturating_add(output))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use work_core::{MessageBlock, RunPhase};

    fn usage(input: u64, output: u64, reasoning: u64, total: u64) -> Usage {
        Usage {
            input_tokens: Some(input),
            output_tokens: Some(output),
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: Some(reasoning),
            total_tokens: Some(total),
        }
    }

    #[test]
    fn computes_ttft_speed_and_rolling_tpm_at_message_end() {
        let start = Instant::now();
        let mut tracker = RunStatsTracker::default();
        tracker.observe(
            "s",
            "agent_start",
            &RunPhase::Accepted,
            start,
            &[],
            None,
            None,
        );
        let block = MessageBlock::Text {
            id: "m".into(),
            text: "a".into(),
        };
        tracker.observe(
            "s",
            "message_update",
            &RunPhase::Text,
            start + Duration::from_millis(200),
            &[block],
            None,
            None,
        );
        tracker.observe(
            "s",
            "message_end",
            &RunPhase::Settled(work_core::SettlementOutcome::Completed),
            start + Duration::from_secs(2),
            &[],
            None,
            Some(&usage(10, 20, 3, 30)),
        );
        let snapshot = tracker.snapshot();
        assert_eq!(snapshot.ttft_ms, Some(200.0));
        assert_eq!(snapshot.latency_ms, Some(2000.0));
        assert_eq!(snapshot.output_tps, Some(10.0));
        assert!(!snapshot.output_tps_estimated);
        assert_eq!(snapshot.rolling_tpm, Some(30.0));
        assert_eq!(snapshot.reasoning_tokens, Some(3.0));
        assert!(!snapshot.running);
    }

    #[test]
    fn reasoning_only_output_starts_ttft() {
        let start = Instant::now();
        let mut tracker = RunStatsTracker::default();
        tracker.observe(
            "s",
            "agent_start",
            &RunPhase::Accepted,
            start,
            &[],
            None,
            None,
        );
        let block = MessageBlock::Thinking {
            id: "m".into(),
            text: "plan".into(),
        };
        tracker.observe(
            "s",
            "message_update",
            &RunPhase::Text,
            start + Duration::from_millis(50),
            &[block],
            None,
            None,
        );
        tracker.observe(
            "s",
            "message_update",
            &RunPhase::Text,
            start + Duration::from_secs(2),
            &[MessageBlock::Thinking {
                id: "m".into(),
                text: "plan more".into(),
            }],
            None,
            None,
        );
        let live = tracker.snapshot();
        assert!(live.output_tps.is_some());
        assert!(live.output_tps_estimated);
        tracker.observe(
            "s",
            "message_end",
            &RunPhase::Text,
            start + Duration::from_secs(3),
            &[],
            None,
            Some(&usage(10, 4, 4, 14)),
        );
        let snapshot = tracker.snapshot();
        assert_eq!(snapshot.ttft_ms, Some(50.0));
        assert_eq!(snapshot.reasoning_tokens, Some(4.0));
        assert!(!snapshot.running);
    }

    #[test]
    fn provider_reported_stream_tokens_are_exact() {
        let start = Instant::now();
        let mut tracker = RunStatsTracker::default();
        tracker.observe(
            "s",
            "agent_start",
            &RunPhase::Accepted,
            start,
            &[],
            None,
            None,
        );
        tracker.observe(
            "s",
            "message_update",
            &RunPhase::Text,
            start + Duration::from_secs(1),
            &[MessageBlock::Text {
                id: "m".into(),
                text: "reply".into(),
            }],
            Some(12),
            None,
        );
        let snapshot = tracker.snapshot();
        assert_eq!(snapshot.output_tps, Some(12.0));
        assert!(!snapshot.output_tps_estimated);
    }
}
