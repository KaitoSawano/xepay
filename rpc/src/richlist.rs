// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The rich list: the accounts with the largest balances and where their coins came from
//! (`getrichlist`, `docs/RICH_LIST.md`).
//!
//! It only reads. It changes no block, no rule and no hash, and it needs no activation height.
//!
//! For every listed address the whole chain is added up once:
//!
//! ```text
//! mined      = sum of block.reward          over the blocks the address mined (subsidy - uncle
//!                                           rewards + fees, exactly what the block credited)
//! uncle      = sum of subsidy / 32          over the uncles the address mined that a block included
//! received   = sum of tx.amount             over the transactions sent to the address
//! sent       = sum of tx.amount + tx.fee    over the transactions the address signed
//! genesis    = genesis block reward         for the GENESIS account only, else 0
//!
//! expected   = genesis + mined + uncle + received - sent
//! unexplained = balance + immature - expected          (0 for every account that the rules produced)
//! ```
//!
//! "Where the coins came from" is a fact of the chain, "fair" is not: the list shows how much of
//! an address came from mining and how much was received, never a verdict.

use crate::block::Block;
use crate::rpc::{to_aldian, to_coin};
use crate::storage::Account;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

/// Rows in an answer when the caller names no limit.
pub const DEFAULT_LIMIT: usize = 100;
/// The most rows one answer holds.
pub const MAX_LIMIT: usize = 500;

/// What the chain says about one address.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Provenance {
    /// Sum of `reward` of the blocks the address mined.
    pub mined: u128,
    /// Sum of the uncle rewards.
    pub uncle: u128,
    /// Sum of the amounts sent to the address.
    pub received: u128,
    /// Sum of amount and fee of what the address signed.
    pub sent: u128,
    /// The genesis allocation (only the GENESIS account has one).
    pub genesis: u128,
    /// Blocks mined.
    pub blocks_mined: u64,
    /// Uncles mined that a block included.
    pub uncles_mined: u64,
    /// Transactions received.
    pub txs_in: u64,
    /// Transactions signed.
    pub txs_out: u64,
    /// Height of the first block that mentions the address (as miner, uncle miner, sender or
    /// receiver).
    pub first_height: Option<u64>,
}

/// One line of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Position, from 1.
    pub rank: usize,
    pub address: String,
    /// Spendable plus immature coins.
    pub total: u64,
    /// Coins that can be spent at the tip (rewards whose maturity height is reached included).
    pub balance: u64,
    /// Rewards that are not mature yet at the tip.
    pub immature: u64,
    pub nonce: u64,
    pub provenance: Provenance,
}

/// The coins of an account at `height`: `(spendable, immature)`. A reward is settled into
/// `account.balance` only when the account is touched, so a reward whose maturity height has been
/// reached still sits in `immature_rewards`; it is spendable and counted as such here, exactly as
/// `StateDB::mature_balance_at` and `immature_balance_of` do. The sums saturate: an account whose
/// coins do not fit in `u64` (it cannot happen, the supply is far below) shows the largest value
/// and a non-zero `unexplained_aldian`, instead of being left out of the list.
pub fn split_of(account: &Account, height: u64) -> (u64, u64) {
    let maturity = crate::consensus::rules::coinbase_maturity_at(height);
    let mut spendable = account.balance;
    let mut immature = 0u64;
    for (credited_at, amount) in &account.immature_rewards {
        if height >= credited_at.saturating_add(maturity) {
            spendable = spendable.saturating_add(*amount);
        } else {
            immature = immature.saturating_add(*amount);
        }
    }
    (spendable, immature)
}

/// The coins of an account: spendable plus immature.
pub fn total_of(account: &Account, height: u64) -> u64 {
    let (spendable, immature) = split_of(account, height);
    spendable.saturating_add(immature)
}

/// The `limit` accounts with the largest totals at `height` (the tip), largest first (equal
/// totals by address). An account without coins is not listed. The provenance of the rows is
/// filled by `fill`.
pub fn top_accounts(accounts: &BTreeMap<String, Account>, limit: usize, height: u64) -> Vec<Row> {
    let mut all: Vec<(String, u64, &Account)> = accounts
        .iter()
        .filter_map(|(addr, acc)| {
            let total = total_of(acc, height);
            if total == 0 {
                None
            } else {
                Some((addr.clone(), total, acc))
            }
        })
        .collect();
    all.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    all.truncate(limit);
    all.into_iter()
        .enumerate()
        .map(|(i, (address, total, acc))| {
            let (balance, immature) = split_of(acc, height);
            Row {
                rank: i + 1,
                address,
                total,
                balance,
                immature,
                nonce: acc.nonce,
                provenance: Provenance::default(),
            }
        })
        .collect()
}

/// Add the chain up for the listed addresses, in one pass over `blocks` (genesis first).
pub fn fill(rows: &mut [Row], blocks: &[Block]) {
    let mut index: HashMap<String, usize> = HashMap::with_capacity(rows.len());
    for (i, r) in rows.iter().enumerate() {
        index.insert(r.address.clone(), i);
    }
    let touch = |rows: &mut [Row], i: usize, height: u64| {
        let p = &mut rows[i].provenance;
        if p.first_height.is_none() {
            p.first_height = Some(height);
        }
    };
    for b in blocks {
        if b.index == 0 {
            // The genesis block: its reward is the balance of the GENESIS account.
            if let Some(&i) = index.get("GENESIS") {
                rows[i].provenance.genesis = u128::from(b.reward);
                touch(rows, i, 0);
            }
            continue;
        }
        if let Some(&i) = index.get(b.mined_for.as_str()) {
            let p = &mut rows[i].provenance;
            p.mined += u128::from(b.reward);
            p.blocks_mined += 1;
            touch(rows, i, b.index);
        }
        let uncle_reward = Block::uncle_reward_for(b.subsidy);
        for u in &b.uncles {
            if let Some(&i) = index.get(u.mined_for.as_str()) {
                let p = &mut rows[i].provenance;
                p.uncle += u128::from(uncle_reward);
                p.uncles_mined += 1;
                touch(rows, i, b.index);
            }
        }
        for t in &b.transactions {
            if let Some(&i) = index.get(t.to.as_str()) {
                let p = &mut rows[i].provenance;
                p.received += u128::from(t.amount);
                p.txs_in += 1;
                touch(rows, i, b.index);
            }
            if let Some(&i) = index.get(t.from.as_str()) {
                let p = &mut rows[i].provenance;
                p.sent += u128::from(t.amount) + u128::from(t.fee);
                p.txs_out += 1;
                touch(rows, i, b.index);
            }
        }
    }
}

/// `balance + immature - (genesis + mined + uncle + received - sent)`: what the chain does not
/// explain. Zero when the account holds exactly what the blocks gave it.
pub fn unexplained(row: &Row) -> i128 {
    let p = &row.provenance;
    let expected = p.genesis as i128 + p.mined as i128 + p.uncle as i128 + p.received as i128
        - p.sent as i128;
    row.total as i128 - expected
}

/// Percentage with two decimals, as text (`"12.34"`). `den == 0` gives `"0.00"`. Whole-number
/// arithmetic, so the answer does not depend on the floating point of the machine.
pub fn percent(num: u128, den: u128) -> String {
    if den == 0 {
        return "0.00".to_string();
    }
    // num * 10000 cannot overflow: num is at most about 2^57 (the supply in ALD).
    let hundredths = num.saturating_mul(10_000) / den;
    format!("{}.{:02}", hundredths / 100, hundredths % 100)
}

/// How an address got its coins, from the numbers alone.
///
/// `genesis`: the GENESIS account. `miner`: at least 90 % of what came in was mined. `receiver`:
/// less than 10 % was mined. `mixed`: in between. `empty`: nothing came in (cannot happen for a
/// listed account, kept so the function is total).
pub fn profile(p: &Provenance) -> &'static str {
    if p.genesis > 0 {
        return "genesis";
    }
    let mined = p.mined + p.uncle;
    let inflow = mined + p.received;
    if inflow == 0 {
        "empty"
    } else if mined * 10 >= inflow * 9 {
        "miner"
    } else if mined * 10 < inflow {
        "receiver"
    } else {
        "mixed"
    }
}

/// The JSON of one row. `supply` is the circulating supply in ALD (for the share of it) and
/// `chain_blocks` the number of blocks after genesis (for the share of blocks mined).
pub fn row_json(row: &Row, supply: u128, chain_blocks: u128) -> Value {
    let p = &row.provenance;
    let mined = p.mined + p.uncle;
    let inflow = mined + p.received;
    let diff = unexplained(row);
    json!({
        "rank": row.rank,
        "address": row.address,
        "total": to_coin(row.total),
        "total_aldian": to_aldian(row.total),
        "balance": to_coin(row.balance),
        "immature": to_coin(row.immature),
        "nonce": row.nonce,
        "share_of_supply_percent": percent(u128::from(row.total), supply),
        "profile": profile(p),
        "first_height": p.first_height,
        "source": {
            "genesis_aldian": p.genesis.to_string(),
            "mined_aldian": p.mined.to_string(),
            "uncle_aldian": p.uncle.to_string(),
            "received_aldian": p.received.to_string(),
            "sent_aldian": p.sent.to_string(),
            "blocks_mined": p.blocks_mined,
            "uncles_mined": p.uncles_mined,
            "transactions_received": p.txs_in,
            "transactions_sent": p.txs_out,
            "mined_percent_of_inflow": percent(mined, inflow),
            "share_of_blocks_percent": percent(u128::from(p.blocks_mined), chain_blocks),
        },
        "unexplained_aldian": diff.to_string(),
        "consistent": diff == 0,
    })
}

/// The whole answer for `getrichlist`: the accounts, the chain, the limit.
pub fn answer(
    accounts: &BTreeMap<String, Account>,
    blocks: &[Block],
    supply: u64,
    limit: usize,
) -> Value {
    let height = blocks.last().map(|b| b.index).unwrap_or(0);
    let mut rows = top_accounts(accounts, limit, height);
    fill(&mut rows, blocks);
    let supply = u128::from(supply);
    let chain_blocks = blocks.len().saturating_sub(1) as u128;
    let mut listed: u128 = 0;
    let mut top10: u128 = 0;
    let mut holders: u64 = 0;
    for acc in accounts.values() {
        if total_of(acc, height) > 0 {
            holders += 1;
        }
    }
    for (i, r) in rows.iter().enumerate() {
        listed += u128::from(r.total);
        if i < 10 {
            top10 += u128::from(r.total);
        }
    }
    let list: Vec<Value> = rows
        .iter()
        .map(|r| row_json(r, supply, chain_blocks))
        .collect();
    json!({
        "height": height,
        "circulating_supply": to_coin(u64::try_from(supply).unwrap_or(u64::MAX)),
        "holders": holders,
        "listed": rows.len(),
        "listed_share_of_supply_percent": percent(listed, supply),
        "top10_share_of_supply_percent": percent(top10, supply),
        "rows": list,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acc(balance: u64) -> Account {
        Account {
            nonce: 0,
            balance,
            immature_rewards: BTreeMap::new(),
            code: Vec::new(),
            storage: BTreeMap::new(),
            auth_hash: Vec::new(),
        }
    }

    #[test]
    fn percent_uses_whole_numbers() {
        assert_eq!(percent(1, 3), "33.33");
        assert_eq!(percent(1, 1), "100.00");
        assert_eq!(percent(0, 5), "0.00");
        assert_eq!(percent(5, 0), "0.00");
    }

    #[test]
    fn the_list_is_sorted_and_cut() {
        let mut m = BTreeMap::new();
        m.insert("b".to_string(), acc(5));
        m.insert("a".to_string(), acc(5));
        m.insert("c".to_string(), acc(9));
        m.insert("z".to_string(), acc(0));
        let rows = top_accounts(&m, 2, 1_000);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].address, "c");
        assert_eq!(rows[1].address, "a"); // equal totals: by address
        assert_eq!(rows[1].rank, 2);
    }

    #[test]
    fn a_reward_is_immature_until_its_maturity_height() {
        let maturity = crate::consensus::rules::coinbase_maturity_at(1_000);
        let mut a = acc(10);
        a.immature_rewards.insert(1_000, 4); // credited at the tip: immature
        a.immature_rewards.insert(1_000 - maturity, 6); // matured at the tip, not settled yet
        assert_eq!(split_of(&a, 1_000), (16, 4));
        assert_eq!(total_of(&a, 1_000), 20);
    }

    #[test]
    fn a_total_that_does_not_fit_is_kept_in_the_list() {
        let mut a = acc(u64::MAX);
        a.immature_rewards.insert(5, 7);
        assert_eq!(total_of(&a, 5), u64::MAX);
        let mut m = BTreeMap::new();
        m.insert("big".to_string(), a);
        assert_eq!(top_accounts(&m, 10, 5).len(), 1);
    }
}
