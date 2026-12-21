use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let proto_dir = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .ok_or("unable to locate workspace root")?
        .join("proto")
        .join("v2");

    let protos = [
        proto_dir.join("common.proto"),
        proto_dir.join("handshake.proto"),
        proto_dir.join("control.proto"),
        proto_dir.join("plugin.proto"),
        proto_dir.join("bulk.proto"),
    ];

    for proto in &protos {
        println!("cargo:rerun-if-changed={}", proto.display());
    }

    let mut config = prost_build::Config::new();
    config.bytes(["."]);
    config.compile_protos(&protos, &[proto_dir])?;

    Ok(())
}
