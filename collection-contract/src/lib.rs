//! clover-reader's collection contract (DESIGN.md §5). The rules are
//! `clover_reader_core::collection`'s; this is the freenet-stdlib wiring. A delta is a
//! whole state, applied like one.

#![allow(unexpected_cfgs)]

use freenet_stdlib::prelude::*;
use clover_reader_core::collection::{self, State as Coll};

pub struct Contract;

fn invalid(e: String) -> ContractError {
    ContractError::InvalidUpdateWithInfo { reason: e }
}

fn held(params: &[u8], state: &[u8]) -> Result<Option<Coll>, ContractError> {
    if state.is_empty() {
        return Ok(None);
    }
    Coll::decode_valid(params, state).map(Some).map_err(invalid)
}

#[contract]
impl ContractInterface for Contract {
    fn validate_state(
        parameters: Parameters<'static>,
        state: State<'static>,
        _related: RelatedContracts<'static>,
    ) -> Result<ValidateResult, ContractError> {
        held(parameters.as_ref(), state.as_ref())?;
        Ok(ValidateResult::Valid)
    }

    fn update_state(
        parameters: Parameters<'static>,
        state: State<'static>,
        data: Vec<UpdateData<'static>>,
    ) -> Result<UpdateModification<'static>, ContractError> {
        let p = parameters.as_ref();
        let mut s = held(p, state.as_ref())?;
        for update in data {
            let bytes = match &update {
                UpdateData::State(x) => x.as_ref(),
                UpdateData::Delta(x) => x.as_ref(),
                UpdateData::StateAndDelta { state, .. } => state.as_ref(),
                _ => return Err(ContractError::InvalidUpdate),
            };
            if let Some(new) = held(p, bytes)? {
                s = Some(collection::merge(s, new));
            }
        }
        Ok(UpdateModification::valid(s.map(|s| s.encode()).unwrap_or_default().into()))
    }

    fn summarize_state(
        parameters: Parameters<'static>,
        state: State<'static>,
    ) -> Result<StateSummary<'static>, ContractError> {
        let s = held(parameters.as_ref(), state.as_ref())?;
        Ok(StateSummary::from(collection::summary(s.as_ref())))
    }

    fn get_state_delta(
        parameters: Parameters<'static>,
        state: State<'static>,
        summary: StateSummary<'static>,
    ) -> Result<StateDelta<'static>, ContractError> {
        let s = held(parameters.as_ref(), state.as_ref())?;
        Ok(StateDelta::from(match s {
            Some(s) if collection::newer_than(&s, summary.as_ref()) => s.encode(),
            _ => vec![],
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use rand::rngs::OsRng;
    use clover_reader_core::collection::{PRIVATE, PUBLIC};
    use clover_reader_core::Params;
    use viso_auth::fixtures;

    const APP: &str = "/v1/contract/web/Clover1/";

    #[test]
    fn sync_and_one_way_through_the_interface() {
        let persona = SigningKey::generate(&mut OsRng);
        let app = SigningKey::generate(&mut OsRng);
        let raw = Params::new(persona.verifying_key().to_bytes(), APP, &[1; 16]).encode();
        let cert = fixtures::cert(&persona, &app, APP);
        let params = Parameters::from(raw.clone());
        let st = |v, vis| State::from(Coll::sign(&raw, v, cert.clone(), vis, vec![v as u8], None, &app).encode());

        assert!(Contract::validate_state(params.clone(), st(1, PRIVATE), Default::default()).is_ok());
        let up = |held: State<'static>, new: State<'static>| {
            Contract::update_state(params.clone(), held, vec![UpdateData::State(new)]).unwrap().new_state.unwrap()
        };
        let empty = State::from(vec![]);
        let s = up(empty.clone(), st(1, PRIVATE));
        let s = up(s, st(2, PUBLIC));
        // a newer private state is ignored once public
        let s = up(s, st(3, PRIVATE));
        assert_eq!(s.as_ref(), st(2, PUBLIC).as_ref());

        // a peer holding nothing catches up through summary and delta
        let summary = Contract::summarize_state(params.clone(), empty.clone()).unwrap();
        let delta = Contract::get_state_delta(params.clone(), s.clone(), summary).unwrap();
        let caught = Contract::update_state(params.clone(), empty, vec![UpdateData::Delta(delta)]).unwrap();
        assert_eq!(caught.new_state.unwrap().as_ref(), s.as_ref());
        // nothing to send to a peer that is up to date
        let summary = Contract::summarize_state(params.clone(), s.clone()).unwrap();
        assert!(Contract::get_state_delta(params.clone(), s.clone(), summary).unwrap().as_ref().is_empty());

        // forged states are refused
        let stranger = SigningKey::generate(&mut OsRng);
        let forged = State::from(Coll::sign(&raw, 9, cert.clone(), PUBLIC, vec![], None, &stranger).encode());
        assert!(Contract::validate_state(params.clone(), forged.clone(), Default::default()).is_err());
        assert!(Contract::update_state(params, s, vec![UpdateData::State(forged)]).is_err());
    }
}
