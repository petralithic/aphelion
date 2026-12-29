//! The particle job (SPU job GUID 4360B202, job_B68E80) and the modules it loads above itself.
//!
//! The parent job hands each module a table of its own functions (local store 0x1E200): random
//! numbers, matrices, curves, DMA. [`parent`] is those functions, so a module's port calls them
//! directly instead of going back into the parent's code.

mod behind;
pub mod blocks;
pub mod bounds;
pub mod commands;
mod curves;
pub mod draw;
pub mod flight;
pub mod frame;
pub mod groups;
pub mod live;
pub mod modules;
pub mod pack;
pub mod parent;
pub mod place;
mod spare;
pub mod spawn;
pub mod state;
pub mod states;
mod strips;
pub mod tracks;
pub mod unpack;
pub mod update;
mod views;
pub mod walk;
pub mod whole;
