//! Astmora Autonomy v3: Clean-Sheet Self-Running, Self-Healing, Self-Evolving Kernel.
//!
//! Architecture:
//! - Layer 0 (`sensor`): 0-Token Homeostasis & EnergyState (`Green | Yellow | Red | Draining`).
//! - Layer 1 (`jobs`, `verifier`, `pump`): Unified 3-Lane Persistent Job Queue
//!   (`immediate | scheduled | long_term`), 0-Token Job Pump, Objective Verifier & FailureClassifier.
//! - Layer 2 (`pump`, `tools`): Fixed Execution Brain Wakeups (`brain-ops`).
//! - Layer 3 (`evolution`, `fitness`): Hub-Centric Darwinian Evolution Engine, Gene Fitness Ledger &
//!   5-Metric Daily Fitness Scoreboard.
//! - Layer 4 (`http`): External Plugin Bidirectional Event Protocol + Observability REST API.

pub mod companion;
pub mod evolution;
pub mod fitness;
pub mod http;
pub mod jobs;
pub mod proposals;
pub mod pump;
pub mod qa_sandbox;
pub mod schema;
pub mod sensor;
pub mod tools;
pub mod verifier;

pub use evolution::EvolutionMode;
pub use pump::AutonomyKernel;
pub use tools::{AutonomyRuntimeHook, AutonomyToolProvider};
