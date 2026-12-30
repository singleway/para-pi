//! The desktop editor and the node validate the same native provider definition.
//! This path performs no I/O and never includes user input in an error.
use std::collections::BTreeSet;

use super::{CapabilityList, ProviderDefinition, ProviderModel, parse_base_url};

const MAX_PROVIDER_ID_BYTES: usize = 96;
const MAX_PROVIDER_NAME_BYTES: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefinitionError {
    Id,
    Name,
    ModelLimit,
    Endpoint,
    ModelIdentity,
    Capabilities,
    TokenCount,
    OutputLimit,
}

pub(crate) fn id_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_PROVIDER_ID_BYTES
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && s != "."
        && s != ".."
}

pub(crate) fn text_ok(s: &str, max: usize) -> bool {
    s.len() <= max && !s.chars().any(char::is_control)
}

pub(crate) fn valid_list(values: &[String], kind: CapabilityList, secrets: &[&str]) -> bool {
    values.len() <= kind.limit()
        && values
            .iter()
            .enumerate()
            .all(|(i, value)| kind.accepts(value, secrets) && !values[..i].contains(value))
}

pub fn validate_definition(d: &ProviderDefinition) -> Result<(), DefinitionError> {
    validate_fields(d)?;
    parse_base_url(&d.base_url).map_err(|_| DefinitionError::Endpoint)?;
    Ok(())
}

pub(crate) fn validate_fields(d: &ProviderDefinition) -> Result<(), DefinitionError> {
    if !id_ok(&d.id) {
        return Err(DefinitionError::Id);
    }
    if !text_ok(&d.name, MAX_PROVIDER_NAME_BYTES) {
        return Err(DefinitionError::Name);
    }
    if d.models.len() > ProviderDefinition::MAX_MODELS {
        return Err(DefinitionError::ModelLimit);
    }
    let mut ids = BTreeSet::new();
    for m in &d.models {
        if m.id.is_empty()
            || !text_ok(&m.id, ProviderModel::MAX_TEXT_BYTES)
            || m.id.trim() != m.id
            || !text_ok(&m.name, ProviderModel::MAX_TEXT_BYTES)
            || !ids.insert(&m.id)
        {
            return Err(DefinitionError::ModelIdentity);
        }
        if m.input
            .as_ref()
            .is_some_and(|v| !valid_list(v, CapabilityList::Input, &[]))
            || m.supported_thinking_levels
                .as_ref()
                .is_some_and(|v| !valid_list(v, CapabilityList::Thinking, &[]))
        {
            return Err(DefinitionError::Capabilities);
        }
        if [m.context_window, m.max_tokens]
            .into_iter()
            .flatten()
            .any(|n| !(1..=ProviderModel::MAX_TOKEN_LIMIT).contains(&n))
        {
            return Err(DefinitionError::TokenCount);
        }
        if m.context_window
            .zip(m.max_tokens)
            .is_some_and(|(c, t)| t > c)
        {
            return Err(DefinitionError::OutputLimit);
        }
    }
    Ok(())
}
