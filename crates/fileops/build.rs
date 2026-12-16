#[path = "../../tools/manifest_res.rs"]
mod manifest_res;

fn main() {
    manifest_res::embed_with(None, Some("../../assets/icons/fileops.ico"));
}
