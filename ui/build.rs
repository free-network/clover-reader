// The predecessor lineage consts (freenet-migrate), from legacy.toml.
fn main() {
    freenet_migrate_build::codegen()
        .registry("legacy.toml")
        .out_file("lineage.rs")
        .emit()
        .expect("codegen the predecessor lineage from legacy.toml");
}
