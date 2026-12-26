//! Fields in a window of a board, solved in full: edge elements on prisms.
//!
//! A board is flat, so a triangulation of the window is extruded through its layers. The equations
//! are `(A / s + G + s·C)·V = I`, with the voltages along the edges of the mesh as unknowns, `A` in
//! 1/nH and `C` in nF. At a real `s` they are real, symmetric and positive definite, also with loss
//! and an open boundary. They are factored once there, and a few solutions span what the ports see
//! at every frequency.

mod front;
mod mesh;
mod window;

pub use mesh::clip;
pub use window::{Body, Cost, Port, Reduced, Shape, Window};
