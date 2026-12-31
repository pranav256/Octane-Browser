fn main() {
    const SERVO_REVISION: &str = "b2782a567d0d71d36429b9eb04b9695db75087c4";
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=servo/.git/HEAD");
    let reference = std::fs::read_to_string("servo/.git/HEAD").expect("Read Servo HEAD");
    if let Some(branch) = reference.trim().strip_prefix("ref: ") {
        println!("cargo:rerun-if-changed=servo/.git/{branch}");
        if std::path::Path::new("servo/.git/packed-refs").exists() {
            println!("cargo:rerun-if-changed=servo/.git/packed-refs");
        }
    }
    let head = std::process::Command::new("git")
        .args(["-C", "servo", "rev-parse", "HEAD"])
        .output()
        .expect("Read the Servo checkout revision with Git");
    assert!(
        head.status.success(),
        "Cannot read the Servo checkout revision"
    );
    assert_eq!(
        String::from_utf8_lossy(&head.stdout).trim(),
        SERVO_REVISION,
        "Servo checkout does not match the Volteia engine pin"
    );
    println!("cargo:rustc-env=VOLTEIA_SERVO_REVISION={SERVO_REVISION}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rustc-link-arg=/export:NvOptimusEnablement");
        println!("cargo:rustc-link-arg=/export:AmdPowerXpressRequestHighPerformance");
        println!("cargo:rerun-if-changed=resources/volteia.rc");
        println!("cargo:rerun-if-changed=resources/volteia.ico");
        let resource =
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("volteia.res");
        let status = std::process::Command::new("llvm-rc.exe")
            .args(["/no-preprocess", "/I", "resources", "/FO"])
            .arg(&resource)
            .arg("resources/volteia.rc")
            .status()
            .expect("Compile the Volteia Windows icon with LLVM");
        assert!(status.success(), "Windows icon resource compilation failed");
        println!("cargo:rustc-link-arg={}", resource.display());
    }
}
