fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut protobuf = tonic_prost_build::Config::new();
    protobuf.protoc_executable(protoc_bin_vendored::protoc_bin_path()?);
    tonic_prost_build::configure()
        .build_server(false)
        .compile_with_config(protobuf, &["proto/started.proto"], &["proto"])?;
    Ok(())
}
