fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=proto");
    // Compiled in Rust, so that building needs no protoc.
    let files = protox::compile(["kurogane/node/v1/node.proto"], ["proto"])?;
    tonic_prost_build::configure()
        // Its `connect` helper would clash with our own Connect call.
        .build_transport(false)
        .compile_fds(files)?;
    Ok(())
}
