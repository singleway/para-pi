//! Footer host contract and the built-in, client-only footer providers.

pub mod registry;

use crate::observability::{
    metrics::{Context, Metrics},
    run_stats::RunStatsSnapshot,
};
use work_core::extensions::RuntimeFooterSnapshot;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FooterContext {
    pub scope: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub thinking: Option<String>,
    pub metrics: Metrics,
    pub context: Context,
    pub tool_calls: usize,
    pub tool_failures: usize,
    pub run_stats: RunStatsSnapshot,
    pub online: bool,
}

impl FooterContext {
    /// Convert the built-in client context to the read-only extension host contract.
    #[must_use]
    pub fn host_snapshot(&self) -> RuntimeFooterSnapshot {
        RuntimeFooterSnapshot {
            online: self.online,
            provider: self.provider.clone(),
            model: self.model.clone(),
            thinking: self.thinking.clone(),
            input_tokens: self.metrics.input,
            output_tokens: self.metrics.output,
            cache_hit_rate: self.metrics.cache_percent,
            cost: self.metrics.cost,
            speed: self.metrics.speed.or(self.run_stats.output_tps),
            ttft_ms: self.run_stats.ttft_ms,
            latency_ms: self.run_stats.latency_ms,
            output_tps: self.run_stats.output_tps,
            output_tps_estimated: self.run_stats.output_tps_estimated,
            rolling_tpm: self.run_stats.rolling_tpm,
            running: self.run_stats.running,
            reasoning_tokens: self.run_stats.reasoning_tokens,
            requests: self.metrics.requests,
            retries: self.metrics.retries,
            context_used_percent: self.context.percent,
            tool_calls: u64::try_from(self.tool_calls).ok(),
            tool_failures: u64::try_from(self.tool_failures).ok(),
        }
    }
}
