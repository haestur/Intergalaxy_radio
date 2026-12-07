//! Core platform-agnostic library for Intergalactic Radio.
//!
//! Provides domain models, typed errors, SQLite persistence with FTS5,
//! secret storage traits, music provider interfaces, matching, sync, and player logic.

pub mod crypto;
pub mod db;
pub mod error;
pub mod matcher;
pub mod models;
pub mod player;
pub mod providers;
pub mod sync;
