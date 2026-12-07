//! Background synchronization worker and `sync_queue` state machine.
//!
//! Full rate-limit-aware Tokio worker is implemented in Stage 5.

/// Maximum retry attempts before marking a sync task as `failed`.
pub const MAX_SYNC_RETRIES: u32 = 5;

/// Maximum concurrent requests allowed per streaming provider.
pub const MAX_CONCURRENT_PER_PROVIDER: usize = 2;
