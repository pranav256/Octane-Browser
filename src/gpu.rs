// Drivers require writable exports; surfman's .drectve static fails to link with lld.
#[cfg(target_os = "windows")]
#[unsafe(no_mangle)]
pub static mut NvOptimusEnablement: u32 = 1;

#[cfg(target_os = "windows")]
#[unsafe(no_mangle)]
pub static mut AmdPowerXpressRequestHighPerformance: u32 = 1;
