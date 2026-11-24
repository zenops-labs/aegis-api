fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The proto is a vendored copy of the canonical contract in aegis-project,
    // pinned by contracts/PINNED_CONTRACT and checked by
    // scripts/verify-contract-pin.sh. ADR-0003 forbids resolving it across
    // repositories at build time, so the build reads the vendored copy; the pin
    // script is what keeps that copy honest. See docs/CONTRACT_PINNING.md.
    let proto_root: &str = "contracts/proto";
    let proto_file: &str = "contracts/proto/aegis/shipment/v1/shipment.proto";

    println!("cargo:rerun-if-changed={proto_file}");

    tonic_prost_build::configure()
        .build_server(false)
        .compile_protos(&[proto_file], &[proto_root])?;

    Ok(())
}
