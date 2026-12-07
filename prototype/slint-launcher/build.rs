#[path = "../../crates/webtools-ipc/build_pe_resource.rs"]
mod pe_resource;

fn main() {
    slint_build::compile_with_config(
        "ui/launcher.slint",
        slint_build::CompilerConfiguration::new()
            .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles),
    )
    .unwrap();

    let manifest_dir = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let repo_root = manifest_dir.parent().unwrap().parent().unwrap();
    pe_resource::embed_for_binary(
        repo_root,
        pe_resource::PeMetadata {
            bin_name: "slint-launcher",
            original_filename: "WebTools.NativeHost.exe",
            file_description: "WebTools Native Host",
        },
    );
}
