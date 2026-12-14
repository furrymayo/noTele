//! The calibration solve (card M2-03). Interface placeholder: worker A
//! replaces this file; nothing here is a result.

use super::{CalError, CalInput, Calibration};

/// Solves mount, lens profiles, crown and fixed poses from `input`.
pub fn calibrate(input: &CalInput) -> Result<Calibration, CalError> {
    let _ = input;
    Err(CalError::NoConvergence {
        detail: "solver not built yet (M2-03 in progress)".into(),
    })
}
