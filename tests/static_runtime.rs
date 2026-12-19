//! `rampp.exe` must start on a PC without the Visual C++ runtime; otherwise
//! Windows refuses to launch it and RAMPP can never explain what is missing.
//! `.cargo/config.toml` links the runtime statically; a `RUSTFLAGS` environment
//! variable silently overrides that file, which is what this test catches.

#[test]
fn rampp_exe_does_not_import_the_visual_cpp_runtime() {
    let exe = std::fs::read(env!("CARGO_BIN_EXE_rampp")).unwrap();
    // Import names are stored uppercase; RAMPP's own lookups use lowercase.
    let import = b"VCRUNTIME140.dll";
    assert!(
        !exe.windows(import.len()).any(|w| w == import),
        "rampp.exe depends on the Visual C++ runtime: is crt-static still set?"
    );
}
