// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Account database and the atomic `Overlay`.
//!
//! Validation never touches `State` directly. It works on an `Overlay` (a
//! scratch copy of the changed accounts). Only after EVERY check of a
//! transaction / block passed is the overlay committed in one step, so a
//! failure at any point leaves the database exactly as it was.

use std::collections::BTreeMap; // deterministic iteration order

use crate::error::ConsensusError; // errors
use crate::types::{AccountState, Address}; // account types

/// All accounts of the chain (an in-memory reference implementation; the node
/// can back it with its own database using the same `get` / `commit` contract).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
    accounts: BTreeMap<Address, AccountState>, // address -> account
}

impl State {
    /// Empty state.
    pub fn new() -> Self {
        State {
            accounts: BTreeMap::new(),
        }
    }

    /// Look up an account.
    pub fn get(&self, address: &Address) -> Option<&AccountState> {
        self.accounts.get(address)
    }

    /// Insert or replace an account (genesis allocations and tests only; the
    /// consensus code never calls this directly).
    pub fn insert(&mut self, account: AccountState) {
        self.accounts.insert(account.address, account);
    }

    /// Number of accounts.
    pub fn len(&self) -> usize {
        self.accounts.len()
    }

    /// True when there are no accounts.
    pub fn is_empty(&self) -> bool {
        self.accounts.is_empty()
    }

    /// Sum of all balances (checked: reports overflow instead of wrapping).
    pub fn total_supply(&self) -> Result<u128, ConsensusError> {
        let mut total: u128 = 0;
        for account in self.accounts.values() {
            total = total
                .checked_add(account.balance)
                .ok_or(ConsensusError::ArithmeticOverflow)?;
        }
        Ok(total)
    }

    /// Write the changed accounts of a finished overlay (infallible, so the
    /// commit itself can never fail half-way).
    pub(crate) fn commit(&mut self, dirty: BTreeMap<Address, AccountState>) {
        for (address, account) in dirty {
            self.accounts.insert(address, account);
        }
    }
}

/// Scratch layer on top of a `State`: reads fall through to the base, writes
/// stay in `dirty` until committed.
pub struct Overlay<'a> {
    base: &'a State,                        // untouched database
    dirty: BTreeMap<Address, AccountState>, // accounts changed so far
}

impl<'a> Overlay<'a> {
    /// New empty overlay over `base`.
    pub fn new(base: &'a State) -> Self {
        Overlay {
            base,
            dirty: BTreeMap::new(),
        }
    }

    /// Current version of an account (dirty copy first, then the base).
    pub fn get(&self, address: &Address) -> Option<AccountState> {
        self.dirty
            .get(address)
            .or_else(|| self.base.get(address))
            .cloned()
    }

    /// Like `get`, but an unknown address yields a fresh account (implicit
    /// account creation on the first incoming payment).
    pub fn get_or_new(&self, address: &Address) -> AccountState {
        self.get(address)
            .unwrap_or_else(|| AccountState::new(*address))
    }

    /// Store a changed account in the overlay.
    pub fn put(&mut self, account: AccountState) {
        self.dirty.insert(account.address, account);
    }

    /// Hand the changed accounts to `State::commit`.
    pub(crate) fn into_dirty(self) -> BTreeMap<Address, AccountState> {
        self.dirty
    }
}
