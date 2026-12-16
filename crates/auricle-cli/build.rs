//! Stamps auricle.exe with version details, so Windows names the engine the
//! way it names the overlay.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The versions come from Cargo.toml.
    winresource::WindowsResource::new()
        .set("ProductName", "Auricle Copilot")
        .set("FileDescription", "Auricle engine")
        .set("CompanyName", "auricle")
        .compile()
        .expect("the version resource compiles");
}
