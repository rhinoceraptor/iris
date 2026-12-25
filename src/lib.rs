//! iris controls webcams and runs a virtual camera with framing, exposure,
//! color and effects. See CLAUDE.md for the plan.

pub mod backend;
pub mod controls;
pub mod decode;
pub mod device;
pub mod output;
pub mod pipeline;
pub mod probe;
pub mod profiles;
pub mod vision;
