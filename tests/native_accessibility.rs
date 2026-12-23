// Link the Windows GPU exports required by build.rs.
use octane as _;

#[path = "../launch/00-baseline/native_accessibility.rs"]
mod baseline;

#[path = "../launch/00-baseline/native_approval.rs"]
mod approval;
