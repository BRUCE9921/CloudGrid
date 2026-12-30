//! Gives the program its icon, its manifest and what Explorer says about it.
fn main() {
    println!("cargo:rerun-if-changed=res");
    let mut r = winresource::WindowsResource::new();
    r.set_icon("res/smooth.ico")
        .set_manifest_file("res/smooth.manifest")
        .set("ProductName", "CloudGrid 4.0")
        .set("FileDescription", "CloudGrid Desktop - Smooth")
        .set("CompanyName", "Smooth contributors")
        .set("OriginalFilename", "smooth.exe")
        .set("InternalName", "smooth")
        .set("LegalCopyright", "Smooth contributors, GPL-3.0");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        use std::{path::PathBuf, process::Command};
        let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let rc = out.join("cloudgrid.rc");
        r.write_resource_file(&rc).expect("write resources");
        let obj = out.join("cloudgrid.o");
        let mut cmd = Command::new("windres");
        if let Ok(gcc) = std::env::var("GRID_GCC") {
            cmd.arg(format!("--preprocessor={gcc}"));
            cmd.args(["--preprocessor-arg=-E", "--preprocessor-arg=-xc", "--preprocessor-arg=-DRC_INVOKED"]);
        }
        assert!(cmd.arg("-i").arg(rc).args(["-O", "coff", "-o"]).arg(&obj).status().unwrap().success());
        println!("cargo:rustc-link-arg={}", obj.display());
    } else if let Err(e) = r.compile() {
        // The program works without it, for those who build without the resource compiler.
        println!("cargo:warning=no icon: {e}");
    }
}
