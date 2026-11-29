use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::*;
use crate::model::conformance::spec;

/// A public operation of the spec.
#[derive(Debug)]
struct SpecOp {
    method: String,
    path: String,
    auth: Option<AuthTier>,
}

/// Public operations by id; `x-excluded` ones are dropped.
fn spec_ops(spec: &Value) -> BTreeMap<String, SpecOp> {
    let default_security = spec.get("security").cloned().unwrap_or(Value::Array(Vec::new()));
    let mut ops = BTreeMap::new();
    for (path, item) in spec["paths"].as_object().expect("paths") {
        for (method, operation) in item.as_object().expect("path item") {
            if !matches!(method.as_str(), "get" | "post" | "put" | "delete" | "patch") {
                continue;
            }
            if operation.get("x-excluded").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let id = operation["operationId"].as_str().expect("operationId").to_owned();
            let security = operation.get("security").unwrap_or(&default_security);
            let op =
                SpecOp { method: method.to_uppercase(), path: path.clone(), auth: tier(security) };
            assert!(ops.insert(id.clone(), op).is_none(), "duplicate operationId {id}");
        }
    }
    ops
}

fn tier(security: &Value) -> Option<AuthTier> {
    let schemes: Vec<Vec<&str>> = security
        .as_array()?
        .iter()
        .map(|requirement| requirement.as_object().map(|r| r.keys().map(String::as_str).collect()))
        .collect::<Option<_>>()?;
    match schemes.iter().map(Vec::as_slice).collect::<Vec<_>>().as_slice() {
        [] => Some(AuthTier::Public),
        [[], ["session"]] => Some(AuthTier::OptionalSession),
        [["session"]] => Some(AuthTier::Session),
        [["session"], ["makerCredential"]] => Some(AuthTier::SessionOrCredential),
        _ => None,
    }
}

fn check_op(ops: &BTreeMap<String, SpecOp>, op: &Op) -> Result<(), String> {
    let spec = ops.get(op.id).ok_or_else(|| format!("{}: not a public operation", op.id))?;
    if spec.method != op.method.as_str() || spec.path != op.path || spec.auth != Some(op.auth) {
        return Err(format!(
            "{}: spec {} {} {:?}, op {} {} {:?}",
            op.id,
            spec.method,
            spec.path,
            spec.auth,
            op.method.as_str(),
            op.path,
            op.auth
        ));
    }
    Ok(())
}

#[test]
fn every_public_operation_is_classified_exactly_once() {
    let ops = spec_ops(spec());
    let mut seen: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mapped: BTreeSet<&str> = ALL.iter().map(|op| op.id).collect();
    for id in &mapped {
        seen.entry(id).or_default().push("ALL");
    }
    for (id, _) in DEFERRED {
        seen.entry(id).or_default().push("DEFERRED");
    }
    for (id, _) in NEVER {
        seen.entry(id).or_default().push("NEVER");
    }
    let duplicated: Vec<_> = seen.iter().filter(|(_, lists)| lists.len() > 1).collect();
    assert!(duplicated.is_empty(), "classified more than once: {duplicated:?}");
    let unknown: Vec<_> = seen.keys().filter(|id| !ops.contains_key(**id)).collect();
    assert!(unknown.is_empty(), "not public operations of the spec: {unknown:?}");
    let missing: Vec<_> = ops.keys().filter(|id| !seen.contains_key(id.as_str())).collect();
    assert!(missing.is_empty(), "unclassified operations: {missing:?}");
}

#[test]
fn every_op_matches_the_spec() {
    let ops = spec_ops(spec());
    let errors: Vec<_> = ALL.iter().filter_map(|op| check_op(&ops, op).err()).collect();
    assert!(errors.is_empty(), "{errors:#?}");
}

#[test]
fn every_public_operation_has_a_known_security() {
    let unknown: Vec<_> = spec_ops(spec())
        .into_iter()
        .filter(|(_, op)| op.auth.is_none())
        .map(|(id, _)| id)
        .collect();
    assert!(unknown.is_empty(), "security not mapped to a tier: {unknown:?}");
}

#[test]
fn op_check_catches_each_mismatch() {
    let ops = spec_ops(spec());
    let venues = Op::get("getVenues", "/v1/venues", Public);
    assert_eq!(check_op(&ops, &venues), Ok(()));
    assert!(check_op(&ops, &Op { method: Method::Post, ..venues }).is_err());
    assert!(check_op(&ops, &Op { path: "/v1/venue", ..venues }).is_err());
    assert!(check_op(&ops, &Op { auth: Session, ..venues }).is_err());
    assert!(check_op(&ops, &Op { id: "getVenue", ..venues }).is_err());
    assert_eq!(check_op(&ops, &GET_EXPOSURE), Ok(()));
    assert_eq!(check_op(&ops, &GET_EXPLORER_TRANSFERS), Ok(()));
}

/// Answer schemas that hold a secret: a session or credential token, a fill's claim secret.
const SECRET_SCHEMAS: &[&str] = &["Session", "CredentialCreated", "CredentialRotated", "Fill"];

/// Whether `value` reaches one of [`SECRET_SCHEMAS`] through its references.
fn holds_secret(value: &Value, seen: &mut BTreeSet<String>) -> bool {
    match value {
        Value::Object(map) => match map.get("$ref").and_then(Value::as_str) {
            Some(reference) => {
                let name = reference.rsplit('/').next().unwrap_or_default();
                SECRET_SCHEMAS.contains(&name)
                    || (seen.insert(reference.to_owned())
                        && holds_secret(&spec()["components"]["schemas"][name], seen))
            }
            None => map.values().any(|value| holds_secret(value, seen)),
        },
        Value::Array(items) => items.iter().any(|value| holds_secret(value, seen)),
        _ => false,
    }
}

#[test]
fn ops_are_secret_exactly_when_an_answer_holds_a_secret() {
    let wrong: Vec<_> = ALL
        .iter()
        .filter(|op| {
            let operation = &spec()["paths"][op.path][op.method.as_str().to_lowercase()];
            let answers = operation["responses"].as_object().expect("responses");
            let secret = answers.iter().any(|(status, answer)| {
                let status: u16 = status.parse().unwrap_or(0);
                ((200..300).contains(&status) || op.answers.contains(&status))
                    && holds_secret(&answer["content"], &mut BTreeSet::new())
            });
            secret != op.secret
        })
        .map(|op| op.id)
        .collect();
    assert!(wrong.is_empty(), "secret flag differs from the spec: {wrong:?}");
}

#[test]
fn excluded_operations_are_dropped() {
    // The public spec has no excluded operation left to test against.
    let spec = serde_json::json!({"paths": {"/v1/a": {
        "get": {"operationId": "kept"},
        "post": {"operationId": "dropped", "x-excluded": true},
    }}});
    let ops = spec_ops(&spec);
    assert!(ops.contains_key("kept"));
    assert!(!ops.contains_key("dropped"));
}
