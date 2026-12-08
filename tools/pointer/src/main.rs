//! Clover Reader's pointer records (DESIGN.md §5 "Upgrades"): freenet-migrate's
//! pointer contract names the current code hash of each app component, signed
//! by a dedicated, long-lived author key kept offline. Third parties resolve it
//! with `freenet_migrate::resolve_app_pointer`.
//!
//! ```text
//! clover-reader-pointer keygen <key file>
//! clover-reader-pointer sign <key file> <app id> <version> <code hash b58> <out dir>
//! clover-reader-pointer codehash <wasm file>
//! ```
//!
//! `sign` writes `<out dir>/<app id>.params` and `.state` for
//! `fdev publish --code pointer-v1.wasm --parameters … contract --state …`
//! (scripts/publish-pointers.sh), after resolving the record it made.

use std::path::Path;

use ed25519_dalek::{Signer, SigningKey};
use freenet_migrate::{
    pointer_contract_id, pointer_params, pointer_signing_message, resolve_app_pointer, PointerFetch,
    PointerFloor, PointerIo, PointerOutcome,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["keygen", file] => keygen(Path::new(file)),
        ["sign", key, app_id, version, code_hash, out] => {
            sign(Path::new(key), app_id, version, code_hash, Path::new(out))
        }
        ["codehash", file] => std::fs::read(file).map_err(|e| format!("{file}: {e}")).map(|wasm| {
            println!("{}", freenet_stdlib::prelude::CodeHash::from_code(&wasm).encode())
        }),
        _ => Err("usage: clover-reader-pointer keygen <key file>\n       \
                  clover-reader-pointer sign <key file> <app id> <version> <code hash b58> <out dir>\n       \
                  clover-reader-pointer codehash <wasm file>"
            .into()),
    };
    if let Err(e) = result {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn keygen(file: &Path) -> Result<(), String> {
    if file.exists() {
        return Err(format!("{} exists: refusing to overwrite an author key", file.display()));
    }
    let key = SigningKey::generate(&mut rand::rngs::OsRng);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(file, hex(&key.to_bytes())).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    }
    println!("{}", bs58::encode(key.verifying_key().as_bytes()).into_string());
    Ok(())
}

fn sign(key: &Path, app_id: &str, version: &str, code_hash: &str, out: &Path) -> Result<(), String> {
    let key = read_key(key)?;
    let vk = key.verifying_key();
    let version: u32 = version.parse().map_err(|_| "the version is a number")?;
    let code_hash: [u8; 32] = bs58::decode(code_hash)
        .into_vec()
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or("the code hash is 32 bytes of base58")?;
    let params = pointer_params(&vk, app_id.as_bytes()).map_err(|e| e.to_string())?;
    let sig = key.sign(&pointer_signing_message(&params, version, &code_hash));
    let state = [&version.to_be_bytes()[..], &code_hash, &sig.to_bytes()].concat();

    // read it back the way consumers do
    struct Served(Vec<u8>);
    impl PointerIo for Served {
        type Error = ();
        async fn get_pointer(&mut self, _: freenet_stdlib::prelude::ContractInstanceId) -> Result<PointerFetch, ()> {
            Ok(PointerFetch::State(self.0.clone()))
        }
    }
    let outcome = futures::executor::block_on(resolve_app_pointer(
        &mut Served(state.clone()),
        &vk,
        app_id.as_bytes(),
        PointerFloor::never_resolved(),
    ))
    .map_err(|e| format!("the record does not resolve: {e:?}"))?;
    match outcome {
        PointerOutcome::Resolved(_) => {}
        other => return Err(format!("the record does not resolve: {other:?}")),
    }

    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    std::fs::write(out.join(format!("{app_id}.params")), &params).map_err(|e| e.to_string())?;
    std::fs::write(out.join(format!("{app_id}.state")), &state).map_err(|e| e.to_string())?;
    let id = pointer_contract_id(&vk, app_id.as_bytes()).map_err(|e| e.to_string())?;
    println!("{app_id} v{version} → pointer contract {id}");
    Ok(())
}

fn read_key(file: &Path) -> Result<SigningKey, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let bytes: [u8; 32] = (0..64)
        .step_by(2)
        .map(|i| text.trim().get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok()))
        .collect::<Option<Vec<u8>>>()
        .and_then(|b| b.try_into().ok())
        .ok_or("the key file holds 64 hex characters")?;
    Ok(SigningKey::from_bytes(&bytes))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_a_record_that_resolves() {
        let dir = std::env::temp_dir().join(format!("clover-reader-pointer-test-{}", std::process::id()));
        let key = dir.join("author.key");
        keygen(&key).unwrap();
        assert!(keygen(&key).is_err(), "never overwrites a key");
        let hash = bs58::encode([7u8; 32]).into_string();
        sign(&key, "clover-reader.collection", "1", &hash, &dir).unwrap();
        let state = std::fs::read(dir.join("clover-reader.collection.state")).unwrap();
        assert_eq!(state.len(), freenet_migrate::POINTER_STATE_LEN);
        assert!(sign(&key, "Bad App", "1", &hash, &dir).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
