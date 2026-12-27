//! Shared concurrency policy for filesystem-heavy work.
//!
//! The impact profile is deliberately separate from an explicit worker count:
//! `--threads` always wins, while the profile controls automatic defaults,
//! queue pressure and cooperative yielding.

use crate::process_priority::PowerSource;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Impact {
    Low,
    #[default]
    Balanced,
    Fast,
}

impl Impact {
    pub const ALL: [Self; 3] = [Self::Low, Self::Balanced, Self::Fast];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Balanced => "balanced",
            Self::Fast => "fast",
        }
    }

    pub fn automatic_workers(self, logical: usize) -> usize {
        let logical = logical.max(1);
        match self {
            // Do not oversubscribe single-core VMs. On shared machines
            // reserve capacity for Explorer, input and other applications.
            Self::Low => (logical / 2).clamp(1, 2),
            Self::Balanced => logical.saturating_sub(1).clamp(1, 4),
            Self::Fast => logical.min(16),
        }
    }

    pub const fn queue_bounds(self) -> (usize, usize) {
        match self {
            Self::Low => (64, 128),
            Self::Balanced => (128, 256),
            Self::Fast => (256, 512),
        }
    }

    pub const fn batch_size(self) -> usize {
        match self {
            Self::Low => 64,
            Self::Balanced => 128,
            Self::Fast => 256,
        }
    }

    pub const fn yield_delay_ms(self) -> u64 {
        match self {
            Self::Low => 3,
            Self::Balanced => 0,
            Self::Fast => 0,
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "low" | "low-impact" | "quiet" => Some(Self::Low),
            "balanced" | "normal" => Some(Self::Balanced),
            "fast" => Some(Self::Fast),
            _ => None,
        }
    }
}

/// Hard safety ceiling for an explicit `--threads`/GUI override.
pub const MAX_WORKERS: usize = 64;
/// Legacy name retained for callers that need the default cap.
pub const DEFAULT_MAX_WORKERS: usize = 8;

#[inline]
pub fn logical_cpus() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .max(1)
}

#[inline]
pub fn worker_count_for(requested: Option<usize>, impact: Impact) -> usize {
    requested
        .unwrap_or_else(|| impact.automatic_workers(logical_cpus()))
        .clamp(1, MAX_WORKERS)
}

#[inline]
pub fn worker_count(requested: Option<usize>) -> usize {
    worker_count_for(requested, Impact::Balanced)
}

pub fn deletion_pool(
    requested: Option<usize>,
    impact: Impact,
) -> Result<rayon::ThreadPool, rayon::ThreadPoolBuildError> {
    pool_builder(requested, impact).build()
}

fn pool_builder(requested: Option<usize>, impact: Impact) -> rayon::ThreadPoolBuilder {
    rayon::ThreadPoolBuilder::new()
        .num_threads(worker_count_for(requested, impact))
        .start_handler(move |_| crate::process_priority::apply(impact))
}

pub fn init_global_pool_for(impact: Impact) {
    let _ = pool_builder(None, impact).build_global();
}

pub fn init_global_pool() {
    init_global_pool_for(Impact::Balanced);
}

#[inline]
pub fn scan_worker_count(total_workers: usize) -> usize {
    total_workers.clamp(1, MAX_WORKERS).div_ceil(4).clamp(1, 4)
}

#[inline]
pub fn delete_worker_count(total_workers: usize) -> usize {
    let total = total_workers.clamp(1, MAX_WORKERS);
    total.saturating_sub(scan_worker_count(total)).max(1)
}

/// Number of entries kept in flight. This is intentionally independent of the
/// input size so tens of thousands of Explorer selections apply backpressure.
#[inline]
pub fn queue_capacity_for(workers: usize, impact: Impact) -> usize {
    let (min, max) = impact.queue_bounds();
    workers.saturating_mul(impact.batch_size()).clamp(min, max)
}

#[inline]
pub fn queue_capacity(workers: usize) -> usize {
    queue_capacity_for(workers, Impact::Balanced)
}

#[inline]
pub fn yield_between_batches(impact: Impact) {
    let ms = impact.yield_delay_ms();
    if ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

#[inline]
pub fn effective_impact_for_power(
    configured: Impact,
    auto_yield_on_battery: bool,
    power: PowerSource,
) -> Impact {
    if auto_yield_on_battery && power == PowerSource::Battery && configured == Impact::Balanced {
        Impact::Low
    } else {
        configured
    }
}

#[inline]
pub fn effective_impact(configured: Impact, auto_yield_on_battery: bool) -> Impact {
    effective_impact_for_power(
        configured,
        auto_yield_on_battery,
        crate::process_priority::system_power_source(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_worker_count_is_safely_clamped() {
        assert_eq!(worker_count_for(Some(0), Impact::Fast), 1);
        assert_eq!(
            worker_count_for(Some(MAX_WORKERS + 100), Impact::Low),
            MAX_WORKERS
        );
    }

    #[test]
    fn automatic_profiles_never_exceed_the_available_cpu_budget() {
        for n in 1..=512 {
            for impact in Impact::ALL {
                assert!((1..=n).contains(&impact.automatic_workers(n)));
            }
            assert!(Impact::Low.automatic_workers(n) <= 2);
            if n > 1 {
                assert!(Impact::Balanced.automatic_workers(n) < n);
            }
        }
    }
    #[test]
    fn profiles_are_bounded_and_distinct() {
        assert!(Impact::Low.automatic_workers(32) <= 3);
        assert!(Impact::Balanced.automatic_workers(32) <= 4);
        assert!(Impact::Fast.automatic_workers(32) <= 16);
        assert_eq!(queue_capacity_for(1, Impact::Low), 64);
        assert_eq!(queue_capacity_for(1, Impact::Fast), 256);
    }

    #[test]
    fn effective_impact_for_power_covers_all_combinations() {
        let cases = [
            // auto_yield_on_battery = false: never changes configured impact
            (Impact::Low, false, PowerSource::Ac, Impact::Low),
            (Impact::Low, false, PowerSource::Battery, Impact::Low),
            (Impact::Low, false, PowerSource::Unknown, Impact::Low),
            (Impact::Balanced, false, PowerSource::Ac, Impact::Balanced),
            (
                Impact::Balanced,
                false,
                PowerSource::Battery,
                Impact::Balanced,
            ),
            (
                Impact::Balanced,
                false,
                PowerSource::Unknown,
                Impact::Balanced,
            ),
            (Impact::Fast, false, PowerSource::Ac, Impact::Fast),
            (Impact::Fast, false, PowerSource::Battery, Impact::Fast),
            (Impact::Fast, false, PowerSource::Unknown, Impact::Fast),
            // auto_yield_on_battery = true: only shifts Balanced -> Low on Battery
            (Impact::Low, true, PowerSource::Ac, Impact::Low),
            (Impact::Low, true, PowerSource::Battery, Impact::Low),
            (Impact::Low, true, PowerSource::Unknown, Impact::Low),
            (Impact::Balanced, true, PowerSource::Ac, Impact::Balanced),
            (Impact::Balanced, true, PowerSource::Battery, Impact::Low),
            (
                Impact::Balanced,
                true,
                PowerSource::Unknown,
                Impact::Balanced,
            ),
            (Impact::Fast, true, PowerSource::Ac, Impact::Fast),
            (Impact::Fast, true, PowerSource::Battery, Impact::Fast),
            (Impact::Fast, true, PowerSource::Unknown, Impact::Fast),
        ];

        for (configured, auto_yield, power, expected) in cases {
            assert_eq!(
                effective_impact_for_power(configured, auto_yield, power),
                expected,
                "configured={configured:?}, auto_yield={auto_yield}, power={power:?}"
            );
        }
    }
}
