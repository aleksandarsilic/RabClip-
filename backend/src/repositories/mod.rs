//! Database-backed repositories.
//!
//! Each module mirrors a Python `repositories/*.py` file and keeps its SQL and
//! JSON shape. The API layer depends on these instead of embedding queries in
//! route handlers.

pub mod clips;
pub mod tasks;
