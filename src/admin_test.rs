#![cfg(test)]

use soroban_sdk::{Env, Val, Vec};

#[test]
fn test_empty_event_vec_type_annotations() {
    let e = Env::default();
    let empty_topics: Vec<Val> = Vec::new(&e);
    assert_eq!(empty_topics.len(), 0);
}
