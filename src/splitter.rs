//! Mutations and storage types for payment splits.

use crate::storage_types::{bump_persistent, DataKey};
use soroban_sdk::{contracterror, contracttype, token, Address, Env, Vec};

pub const TOTAL_BPS: u32 = 10_000;
pub const MAX_SPLITS_PER_SENDER: u32 = 256;
pub const MAX_PAGE_SIZE: u32 = 50;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum SplitterError {
    NotAuthorized = 1,
    SplitNotFound = 2,
    RecipientNotFound = 3,
    SenderIndexLimitReached = 4,
    InvalidSplitConfig = 5,
    InvalidAmount = 6,
    AlreadyDistributed = 7,
    DuplicateRecipient = 8,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SplitShare {
    pub recipient: Address,
    pub bps: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SplitRecord {
    pub id: u64,
    pub sender: Address,
    pub token: Address,
    pub total_amount: i128,
    pub shares: Vec<SplitShare>,
    pub distributed: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SplitterDataKey {
    NextSplitId,
    Split(u64),
    SenderSplits(Address),
}

fn validate_shares(
    recipients: &Vec<Address>,
    shares_bps: &Vec<u32>,
) -> Result<Vec<SplitShare>, SplitterError> {
    if recipients.is_empty() || shares_bps.is_empty() || recipients.len() != shares_bps.len() {
        return Err(SplitterError::InvalidSplitConfig);
    }

    let mut total_bps: u32 = 0;
    let mut shares = Vec::new(recipients.env());

    for i in 0..recipients.len() {
        let recipient = recipients.get(i).unwrap();
        let bps = shares_bps.get(i).unwrap();
        if bps == 0 {
            return Err(SplitterError::InvalidSplitConfig);
        }
        total_bps = total_bps.saturating_add(bps);
        shares.push_back(SplitShare { recipient, bps });
    }

    if total_bps != TOTAL_BPS {
        panic!("split shares must total 10000 bps, got {}", total_bps);
    }

    Ok(shares)
}

/// Creates a payment split record and returns its new `split_id`.
pub fn create_split(
    env: &Env,
    sender: Address,
    token: Address,
    total_amount: i128,
    recipients: Vec<Address>,
    shares_bps: Vec<u32>,
) -> Result<u64, SplitterError> {
    sender.require_auth();

    if total_amount <= 0 {
        return Err(SplitterError::InvalidAmount);
    }

    let shares = validate_shares(&recipients, &shares_bps)?;

    let next_id: u64 = env
        .storage()
        .persistent()
        .get(&SplitterDataKey::NextSplitId)
        .unwrap_or(1);
    let split_id = next_id;
    let updated_next = next_id.saturating_add(1);

    let record = SplitRecord {
        id: split_id,
        sender,
        token,
        total_amount,
        shares,
        distributed: false,
    };

    let split_key = SplitterDataKey::Split(split_id);
    env.storage()
        .persistent()
        .set(&SplitterDataKey::NextSplitId, &updated_next);
    env.storage().persistent().set(&split_key, &record);
    bump_persistent(env, &DataKey::Split(split_id));

    Ok(split_id)
}

/// Replaces `old_recipient` with `new_recipient` on `split_id` without changing
/// that recipient's basis-point share.
pub fn replace_split_recipient(
    env: &Env,
    caller: &Address,
    split_id: u64,
    old_recipient: &Address,
    new_recipient: &Address,
) -> Result<(), SplitterError> {
    caller.require_auth();

    let key = SplitterDataKey::Split(split_id);
    let mut record: SplitRecord = env
        .storage()
        .persistent()
        .get(&key)
        .ok_or(SplitterError::SplitNotFound)?;

    if &record.sender != caller {
        return Err(SplitterError::NotAuthorized);
    }
    if record.distributed {
        return Err(SplitterError::AlreadyDistributed);
    }

    for entry in record.shares.iter() {
        if &entry.recipient == new_recipient {
            return Err(SplitterError::DuplicateRecipient);
        }
    }

    let mut updated = Vec::new(env);
    let mut found = false;
    for mut item in record.shares.iter() {
        if &item.recipient == old_recipient {
            item.recipient = new_recipient.clone();
            found = true;
        }
        updated.push_back(item);
    }

    if !found {
        return Err(SplitterError::RecipientNotFound);
    }

    record.shares = updated;
    env.storage().persistent().set(&key, &record);
    bump_persistent(env, &DataKey::Split(split_id));
    Ok(())
}

/// Distributes a split's funds across recipients using
/// `total_amount * share_bps / TOTAL_BPS`.
pub fn distribute_split(
    env: &Env,
    caller: Address,
    split_id: u64,
) -> Result<i128, SplitterError> {
    caller.require_auth();

    let key = SplitterDataKey::Split(split_id);
    let mut record: SplitRecord = env
        .storage()
        .persistent()
        .get(&key)
        .ok_or(SplitterError::SplitNotFound)?;

    if &record.sender != &caller {
        return Err(SplitterError::NotAuthorized);
    }
    if record.distributed {
        return Err(SplitterError::AlreadyDistributed);
    }

    record.distributed = true;
    env.storage().persistent().set(&key, &record);

    let token_client = token::Client::new(env, &record.token);
    let contract_address = env.current_contract_address();
    let mut total_distributed: i128 = 0;

    for share in record.shares.iter() {
        let payout = (record.total_amount * (share.bps as i128)) / (TOTAL_BPS as i128);
        if payout > 0 {
            token_client.transfer(&contract_address, &share.recipient, &payout);
            total_distributed = total_distributed.saturating_add(payout);
        }
    }

    Ok(total_distributed)
}

/// Creates one escrow per recipient for its share of the split and returns the
/// new escrow ids. The last recipient receives any rounding remainder.
pub fn split_to_escrow(
    e: &Env,
    sender: &Address,
    split_id: u64,
    deadline_ledger: u32,
) -> Vec<u32> {
    sender.require_auth();

    let key = SplitterDataKey::Split(split_id);
    let mut split: SplitRecord = e
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or_else(|| panic!("SplitNotFound: no split with id {}", split_id));

    if &split.sender != sender {
        panic!("Unauthorized: only the split sender may convert it to escrows");
    }
    if split.distributed {
        panic!(
            "SplitAlreadyDistributed: split {} has already been distributed",
            split_id
        );
    }

    split.distributed = true;
    e.storage().persistent().set(&key, &split);

    let mut ids = Vec::new(e);
    let last = split.shares.len().saturating_sub(1);
    let mut allocated: i128 = 0;
    for i in 0..split.shares.len() {
        let share = split.shares.get(i).unwrap();
        let amount = if i == last {
            split.total_amount - allocated
        } else {
            split
                .total_amount
                .checked_mul(share.bps as i128)
                .unwrap_or_else(|| panic!("SplitOverflow: share calculation overflows"))
                / (TOTAL_BPS as i128)
        };
        allocated += amount;
        if amount > 0 {
            ids.push_back(crate::escrow::create(
                e,
                sender,
                &share.recipient,
                &split.token,
                amount,
                deadline_ledger,
            ));
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::vec;

    #[test]
    fn replaces_recipient_without_changing_share() {
        let e = Env::default();
        e.mock_all_auths();
        let sender = Address::generate(&e);
        let old = Address::generate(&e);
        let other = Address::generate(&e);
        let new = Address::generate(&e);

        let split = SplitRecord {
            id: 7,
            sender: sender.clone(),
            token: Address::generate(&e),
            total_amount: 1_000,
            shares: vec![
                &e,
                SplitShare {
                    recipient: old.clone(),
                    bps: 6_000,
                },
                SplitShare {
                    recipient: other,
                    bps: 4_000,
                },
            ],
            distributed: false,
        };
        e.storage()
            .persistent()
            .set(&SplitterDataKey::Split(7), &split);

        replace_split_recipient(&e, &sender, 7, &old, &new).unwrap();

        let updated: SplitRecord = e
            .storage()
            .persistent()
            .get(&SplitterDataKey::Split(7))
            .unwrap();
        assert_eq!(updated.shares.get(0).unwrap().recipient, new);
        assert_eq!(updated.shares.get(0).unwrap().bps, 6_000);
        assert_eq!(updated.shares.get(1).unwrap().bps, 4_000);
    }

    #[test]
    fn refuses_replacement_after_distribution() {
        let e = Env::default();
        e.mock_all_auths();
        let sender = Address::generate(&e);
        let old = Address::generate(&e);

        let split = SplitRecord {
            id: 8,
            sender: sender.clone(),
            token: Address::generate(&e),
            total_amount: 1_000,
            shares: vec![
                &e,
                SplitShare {
                    recipient: old.clone(),
                    bps: 10_000,
                },
            ],
            distributed: true,
        };
        e.storage()
            .persistent()
            .set(&SplitterDataKey::Split(8), &split);

        let err = replace_split_recipient(&e, &sender, 8, &old, &Address::generate(&e)).unwrap_err();
        assert_eq!(err, SplitterError::AlreadyDistributed);
    }
}