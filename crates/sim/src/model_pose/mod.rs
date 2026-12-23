//! Low-level build104319 gameplay-pose contracts and native numerical kernels.
//!
//! This is an isolated checkpoint, not an authoritative live-pose provider.
//! No body, actor, shot, or replication path consumes these modules yet. The
//! attachment chain itself needs the terrain-derived air phase, so integration
//! waits for the canonical query world rather than introducing another scene.
//! See LiveHeroPose.md and LiveHeroPoseSceneQuery.md for the exact dependency.

pub mod angles;
pub mod biped;
pub mod body;
pub mod eval;
pub mod frames;
pub mod hit;
pub mod input;
pub mod math;
pub mod requests;
pub mod source;
pub mod terrain;

#[cfg(test)]
pub(crate) mod tests;
