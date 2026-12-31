//! Check the value fields of NewScriptEventLoopProcessInfo without transferring live endpoints.
use std::os::windows::ffi::OsStrExt;
use std::process::ExitCode;

use servo::resources::{Resource, ResourceBytes, read_bytes};
use servo_config::{opts::Opts, prefs::Preferences};

#[allow(dead_code)] // Reuse the native navigation fixture without its standalone entry point.
mod native_accessibility;

const LIMIT: u32 = 512 * 1024;
const TEXT_BYTES: usize = 256 * 1024;

unsafe extern "C" {
    fn launch_preferences(path: *const u16, data: *const u8, size: u32, sandboxed: bool) -> i32;
    fn read_preferences(handle: usize, data: *mut u8, size: u32) -> bool;
    fn check_child(parent: u32, path: *const u16, pipe: usize, reply: usize) -> i32;
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let wide = |i: usize| args[i].encode_wide().chain([0]).collect::<Vec<_>>();
    if args.len() == 7 && (args[0] == "--child" || args[0] == "--sandbox-child") {
        let sandboxed = args[0] == "--sandbox-child";
        let number = |i: usize| args[i].to_str().unwrap().parse::<usize>().unwrap();
        let size = u32::try_from(number(6)).unwrap();
        assert!((1..=LIMIT).contains(&size));
        let mut data = vec![0; size as usize];
        // SAFETY: the launcher consumes the inherited reader and fills exactly this buffer.
        assert!(unsafe { read_preferences(number(5), data.as_mut_ptr(), size) });
        let valid = match postcard::take_from_bytes::<(Opts, Preferences, ResourceBytes)>(&data) {
            Ok(((opts, prefs, icon), []))
                if icon.as_ref() == read_bytes(Resource::BrokenImageIcon).as_ref() =>
            {
                native_accessibility::verify_stale_link_with_config(opts, prefs);
                let options = servo_config::opts::get();
                assert_eq!(options.random_pipeline_closure_seed, Some(42));
                assert!(!options.brokered_script_namespaces);
                let installed = servo_config::prefs::get();
                assert_eq!(installed.embedder_name, "Volteia fixture");
                assert_eq!(
                    installed.dom_testbinding_preference_value_string_test,
                    "x".repeat(TEXT_BYTES)
                );
                true
            }
            _ => false,
        };
        // SAFETY: the NUL-terminated marker lives through the call, which owns both pipe ends.
        let permissions = unsafe {
            check_child(
                number(1).try_into().unwrap(),
                wide(2).as_ptr(),
                number(3),
                number(4),
            )
        };
        assert_eq!(permissions, if sandboxed { 20 } else { 10 });
        println!("sandboxed={sandboxed} bytes={size} write_denied=true valid={valid}");
        return if valid {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(73)
        };
    }

    assert_eq!(args.len(), 1);
    let marker = wide(0);
    let opts = Opts {
        // The broker flag stays in the parent. The seed is inert without a closure probability.
        brokered_script_namespaces: true,
        random_pipeline_closure_seed: Some(42),
        ..Opts::default()
    };
    let prefs = Preferences {
        accessibility_enabled: true,
        embedder_name: "Volteia fixture".into(),
        dom_testbinding_preference_value_string_test: "x".repeat(TEXT_BYTES),
        ..Preferences::default()
    };
    let mut data = vec![0; LIMIT as usize];
    let icon = read_bytes(Resource::BrokenImageIcon);
    assert!(!icon.as_ref().is_empty());
    let size = postcard::to_slice(&(opts, prefs, icon), &mut data)
        .unwrap()
        .len();
    assert!(size > TEXT_BYTES && size < data.len());
    let check = |bytes: &[u8], expected| {
        for sandboxed in [false, true] {
            // SAFETY: launch copies the bounded slice before returning.
            let result = unsafe {
                launch_preferences(
                    marker.as_ptr(),
                    bytes.as_ptr(),
                    bytes.len() as u32,
                    sandboxed,
                )
            };
            assert_eq!(result, expected);
        }
    };
    check(&data[..size], 0);
    check(&data[..size - 1], 73);
    check(&data[..size + 1], 73);
    data[size - 1] ^= 1;
    check(&data[..size], 73);
    ExitCode::SUCCESS
}
