//! freenet-migrate's hash guard (DESIGN.md §5 "Upgrades"): once a release is
//! recorded in contracts/RELEASED.toml, a changed contract or delegate wasm must
//! register the released code hash as a predecessor in legacy.toml, or the
//! rebuild strands every collection and the delegate's secrets.

use freenet_migrate_build::{check_migration_guard, code_hash_b58, Component, Registry};

#[test]
fn a_changed_wasm_registers_the_released_one() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let registry = Registry::from_path(format!("{dir}/legacy.toml")).expect("legacy.toml parses");
    let Ok(released) = std::fs::read_to_string(format!("{dir}/contracts/RELEASED.toml")) else {
        // nothing released yet: nothing to strand
        return;
    };
    let value = |name: &str| {
        released
            .lines()
            .find_map(|l| l.strip_prefix(name)?.trim_start().strip_prefix('=')?.trim().strip_prefix('"')?.strip_suffix('"'))
            .unwrap_or_else(|| panic!("RELEASED.toml lacks {name}"))
            .to_owned()
    };
    for (component, name, file) in [
        (Component::Contract, "collection", "clover_reader_collection_contract.wasm"),
        (Component::Delegate, "delegate", "clover_reader_delegate.wasm"),
    ] {
        let wasm = std::fs::read(format!("{dir}/contracts/{file}")).unwrap();
        let outcome = check_migration_guard(component, &value(name), &code_hash_b58(&wasm), &registry).unwrap();
        assert!(outcome.passes(), "{}", outcome.advice(component).unwrap_or_default());
    }
}
