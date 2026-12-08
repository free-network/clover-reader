//! clover-reader's devices contract (DESIGN.md §5 "Vault key and devices"): a
//! grow-only set of signed records, merged by union. The rules are
//! `clover_reader_core::devices`'s; this is the freenet-stdlib wiring. A delta is a
//! whole state, applied like one.

#![allow(unexpected_cfgs)]

use freenet_stdlib::prelude::*;
use clover_reader_core::devices::State as Devices;

pub struct Contract;

fn invalid(e: String) -> ContractError {
    ContractError::InvalidUpdateWithInfo { reason: e }
}

fn decode(b: &[u8]) -> Result<Devices, ContractError> {
    Devices::decode(b).map_err(ContractError::Deser)
}

#[contract]
impl ContractInterface for Contract {
    fn validate_state(
        parameters: Parameters<'static>,
        state: State<'static>,
        _related: RelatedContracts<'static>,
    ) -> Result<ValidateResult, ContractError> {
        decode(state.as_ref())?.check(parameters.as_ref()).map_err(invalid)?;
        Ok(ValidateResult::Valid)
    }

    fn update_state(
        parameters: Parameters<'static>,
        state: State<'static>,
        data: Vec<UpdateData<'static>>,
    ) -> Result<UpdateModification<'static>, ContractError> {
        let mut s = decode(state.as_ref())?;
        for update in data {
            let bytes = match &update {
                UpdateData::State(x) => x.as_ref(),
                UpdateData::Delta(x) => x.as_ref(),
                UpdateData::StateAndDelta { state, .. } => state.as_ref(),
                _ => return Err(ContractError::InvalidUpdate),
            };
            s.union(decode(bytes)?);
        }
        // every record must hold in the union (they only refer to each other)
        s.check(parameters.as_ref()).map_err(invalid)?;
        Ok(UpdateModification::valid(s.encode().into()))
    }

    fn summarize_state(
        _parameters: Parameters<'static>,
        state: State<'static>,
    ) -> Result<StateSummary<'static>, ContractError> {
        Ok(StateSummary::from(decode(state.as_ref())?.summary()))
    }

    fn get_state_delta(
        _parameters: Parameters<'static>,
        state: State<'static>,
        summary: StateSummary<'static>,
    ) -> Result<StateDelta<'static>, ContractError> {
        let s = decode(state.as_ref())?;
        // ponytail: the whole state when the record sets differ; it is capped
        // at 2048 small records, send only the missing ones if that grows.
        Ok(StateDelta::from(if s.summary() == summary.as_ref() { vec![] } else { s.encode() }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use rand::rngs::OsRng;
    use clover_reader_core::devices::{Body, Record};
    use clover_reader_core::Params;
    use viso_auth::fixtures;

    const APP: &str = "/v1/contract/web/Clover1/";

    #[test]
    fn two_devices_merge_by_union() {
        let persona = SigningKey::generate(&mut OsRng);
        let raw = Params::new(persona.verifying_key().to_bytes(), APP, clover_reader_core::DEVICES).encode();
        let params = Parameters::from(raw.clone());
        let (a, b) = (SigningKey::generate(&mut OsRng), SigningKey::generate(&mut OsRng));
        let one = |k: &SigningKey| {
            let mut s = Devices::default();
            s.insert(Record::sign(&raw, Body::Device { cert: fixtures::cert(&persona, k, APP) }, k));
            State::from(s.encode())
        };
        let up = |held: State<'static>, new: State<'static>| {
            Contract::update_state(params.clone(), held, vec![UpdateData::Delta(StateDelta::from(new.as_ref().to_vec()))]).unwrap().new_state.unwrap()
        };
        let ab = up(one(&a), one(&b));
        let ba = up(one(&b), one(&a));
        assert_eq!(ab.as_ref(), ba.as_ref());
        assert!(Contract::validate_state(params.clone(), ab.clone(), Default::default()).is_ok());
        assert_eq!(Devices::decode(ab.as_ref()).unwrap().active().len(), 2);

        let summary = Contract::summarize_state(params.clone(), ab.clone()).unwrap();
        assert!(Contract::get_state_delta(params.clone(), ab.clone(), summary).unwrap().as_ref().is_empty());
        let summary = Contract::summarize_state(params.clone(), one(&a)).unwrap();
        assert_eq!(Contract::get_state_delta(params.clone(), ab.clone(), summary).unwrap().as_ref(), ab.as_ref());

        // a record from a non-device is refused
        let stranger = SigningKey::generate(&mut OsRng);
        let mut bad = Devices::default();
        bad.insert(Record::sign(&raw, Body::Vault { id: [1; 8], seq: 0 }, &stranger));
        assert!(Contract::update_state(params, ab, vec![UpdateData::State(State::from(bad.encode()))]).is_err());
    }
}
