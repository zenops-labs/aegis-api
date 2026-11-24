fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The proto lives inside this repository rather than at a cross-repository
    // relative path, because ADR-0003 forbids resolving a contract across
    // repositories at build time. See docs/CONTRACT_GAPS.md for why this copy is
    // authoritative for now and what replaces it.
    let proto_dir: &str = "contracts/proto";
    let proto_file: &str = "contracts/proto/shipment.proto";

    println!("cargo:rerun-if-changed={proto_file}");

    tonic_prost_build::configure()
        .build_server(false)
        .compile_protos(&[proto_file], &[proto_dir])?;

    Ok(())
}
