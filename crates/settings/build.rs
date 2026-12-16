//! Embeds settings.manifest: Common Controls v6 (themed list/tree), per-monitor DPI, long paths.
#[path = "../../tools/manifest_res.rs"]
mod manifest_res;

fn main() {
    manifest_res::embed("settings.manifest");
}
