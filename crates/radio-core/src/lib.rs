//! Core platform-agnostic library for Intergalactic Radio.
//!
//! Provides domain models, typed errors, SQLite persistence with FTS5,
//! secret storage traits and AEAD encryption, music provider interfaces,
//! matching, aggregated search, sync, and player logic.

pub mod crypto;
pub mod db;
pub mod error;
pub mod matcher;
pub mod models;
pub mod player;
pub mod providers;
pub mod search;
pub mod sync;
