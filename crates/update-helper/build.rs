#[path = "../webtools-ipc/build_pe_resource.rs"]
mod pe_resource;

fn main() {
    let manifest_dir = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let repo_root = manifest_dir.parent().unwrap().parent().unwrap();
    pe_resource::embed_for_binary(
        repo_root,
        pe_resource::PeMetadata {
            bin_name: "webtools_update_helper",
            original_filename: "WebTools.UpdateHelper.exe",
            file_description: "WebTools Update Helper",
        },
    );
}
