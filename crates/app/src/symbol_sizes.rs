//! Adjacent scales share a sheet so related icons can share a draw call.
pub(super) const BANDS: [[usize; 2]; 3] = [[16, 18], [24, 32], [40, 48]];
pub(super) const COLUMNS: usize = 10;
